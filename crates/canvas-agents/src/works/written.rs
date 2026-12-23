//! What an agent program writes in the history of its own conversation: with
//! `-p` it can print nothing for hours, and it needs almost no processor time
//! while it waits for its model. So this is a sign of life beside the output.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_model::agent::AgentKind;

use super::spawn::RunSpec;
use super::wrote;
use crate::agents::opencode_history;

/// So often the database of OpenCode is read, which can be large.
const DATABASE: Duration = Duration::from_secs(60);

pub struct Written {
    spec: RunSpec,
    began_ms: u64,
    /// The size of each file of the conversation.
    files: BTreeMap<PathBuf, u64>,
    /// OpenCode: when it was read, its conversation, and the number of its last event.
    read: Option<Instant>,
    session: Option<String>,
    event: Option<i64>,
    grown: u64,
}

impl Written {
    /// Before the program starts: a conversation that goes on has a history.
    pub fn new(spec: &RunSpec) -> Written {
        let mut written = Written { spec: spec.clone(), began_ms: super::now_ms(), files: BTreeMap::new(), read: None, session: spec.conversation.clone(), event: None, grown: 0 };
        written.grown();
        written.grown = 0;
        written
    }

    /// Bytes (OpenCode: looks with something new) since the start; it never falls.
    pub fn grown(&mut self) -> u64 {
        if kind(&self.spec) == Some(AgentKind::OpenCode) {
            self.database();
            return self.grown;
        }
        for path in files(&self.spec) {
            // The size in the folder can be an old one while the file is open.
            let Ok(size) = std::fs::File::open(&path).and_then(|file| file.metadata()).map(|meta| meta.len()) else { continue };
            let before = self.files.insert(path, size).unwrap_or(0);
            self.grown += size.saturating_sub(before);
        }
        self.grown
    }

    fn database(&mut self) {
        if self.read.is_some_and(|read| read.elapsed() < DATABASE) {
            return;
        }
        self.read = Some(Instant::now());
        if self.session.is_none()
            // Of two new ones in one folder nobody knows whose they are.
            && let [(id, _)] = &opencode_history::discover_new_sessions(&self.spec.cwd, self.began_ms)[..]
        {
            self.session = Some(id.clone());
        }
        let event = self.session.as_ref().and_then(|id| opencode_history::last_event(&opencode_history::db_path(), id));
        if event.is_some() && event != self.event {
            self.event = event;
            self.grown += 1;
        }
    }
}

fn kind(spec: &RunSpec) -> Option<AgentKind> {
    let name = Path::new(&spec.program).file_stem()?.to_str()?;
    crate::agents::ALL.into_iter().find(|kind| kind.id().eq_ignore_ascii_case(name))
}

/// The history of the run, with that of the agents that it started.
fn files(spec: &RunSpec) -> Vec<PathBuf> {
    match kind(spec) {
        Some(AgentKind::Claude) => wrote::transcripts(spec),
        Some(AgentKind::Copilot) => {
            let Some(id) = spec.conversation.as_ref().filter(|id| crate::index::is_session_id(id)) else { return Vec::new() };
            let home = spec.env.iter().rev().find(|(name, _)| name == "COPILOT_HOME").map_or_else(crate::copilot_cfg::copilot_home, |(_, dir)| dir.into());
            vec![home.join("session-state").join(id).join("events.jsonl")]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::works::testing::Temp;

    #[test]
    fn only_what_this_run_adds_to_its_own_history_is_a_sign_of_life() {
        let temp = Temp::new("written");
        let id = "0a1b2c3d-0000-4000-8000-00000000000a";
        let claude = temp.join("projects").join("-work");
        let copilot = temp.join("session-state").join(id);
        for (program, own, other) in [("claude", claude.join(format!("{id}.jsonl")), claude.join("0a1b2c3d-0000-4000-8000-00000000000b.jsonl")), ("copilot", copilot.join("events.jsonl"), temp.join("session-state").join("other").join("events.jsonl"))] {
            let add = |path: &Path, text: &str| {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                write!(std::fs::File::options().create(true).append(true).open(path).unwrap(), "{text}").unwrap();
            };
            let env = ["CLAUDE_CONFIG_DIR", "COPILOT_HOME"].map(|name| (name.to_owned(), temp.display().to_string()));
            let spec = RunSpec { program: temp.join(program).display().to_string(), conversation: Some(id.into()), cwd: "/work".into(), env: env.into(), ..RunSpec::default() };
            let mut new = Written::new(&spec);
            assert_eq!(new.grown(), 0, "{program}: nothing is there");
            add(&own, "{}\n");
            assert_eq!(new.grown(), 3, "{program}");
            let mut goes_on = Written::new(&spec);
            add(&other, "{\"a\":1}\n");
            assert_eq!((goes_on.grown(), new.grown()), (0, 3), "{program}: an earlier run and another conversation");
            add(&own, "{}\n");
            assert_eq!((goes_on.grown(), goes_on.grown()), (3, 3), "{program}");
            if program == "claude" {
                add(&claude.join(id).join("subagents").join("agent-1.jsonl"), "{}\n");
                assert_eq!(goes_on.grown(), 6, "an agent that it started");
            }
        }
    }

    #[test]
    fn another_program_has_no_history() {
        let spec = RunSpec { program: "/bin/paint".into(), conversation: Some("0a1b2c3d-0000-4000-8000-00000000000a".into()), ..RunSpec::default() };
        assert_eq!(Written::new(&spec).grown(), 0);
    }
}
