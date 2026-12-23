//! The calls of an agent program in its transcript, for [`Repeat`]: with `-p`
//! it prints only its last text, so its output does not show that it does the
//! same again and again. Only the calls of the run itself, not of the agents
//! that it starts.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use serde_json::Value;

use super::repeat::Repeat;
use super::secrets::Redactor;
use super::spawn::RunSpec;

/// Read in one look; the next look goes on there.
const MAX_LOOK: u64 = 4 << 20;
/// A longer line, with a whole file in it, is a call like no other.
const MAX_LINE: usize = 1 << 20;
/// Calls that wait for their results.
const MAX_ASKED: usize = 64;

pub struct Calls {
    spec: RunSpec,
    redactor: Redactor,
    path: Option<PathBuf>,
    /// What is read.
    at: u64,
    line: Vec<u8>,
    long: bool,
    /// (id, name and input)
    asked: VecDeque<(String, String)>,
    repeat: Repeat,
    repeats: u32,
}

impl Calls {
    /// Before the program starts: a conversation that goes on has calls of
    /// earlier runs.
    pub fn new(spec: &RunSpec, redactor: Redactor) -> Calls {
        let path = super::wrote::transcript(spec);
        let at = path.as_ref().and_then(|path| path.metadata().ok()).map_or(0, |meta| meta.len());
        Calls { spec: spec.clone(), redactor, path, at, line: Vec::new(), long: false, asked: VecDeque::new(), repeat: Repeat::default(), repeats: 0 }
    }

    /// How often it did the same, and the last call.
    pub fn look(&mut self) -> (u32, &str) {
        if self.path.is_none() {
            self.path = super::wrote::transcript(&self.spec);
        }
        // What cannot be read now is read later.
        if let Some(mut file) = self.path.as_ref().and_then(|path| std::fs::File::open(path).ok())
            && file.seek(SeekFrom::Start(self.at)).is_ok()
        {
            let mut new = Vec::new();
            let _ = file.take(MAX_LOOK).read_to_end(&mut new);
            self.at += new.len() as u64;
            self.feed(&new);
        }
        (self.repeats, self.repeat.line())
    }

    fn feed(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.line.len() + part.len() > MAX_LINE {
                self.long = true;
                self.line.clear();
            }
            if !self.long {
                self.line.extend(part);
            }
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                if std::mem::take(&mut self.long) {
                    (self.repeat, self.repeats) = (Repeat::default(), 0);
                } else if let Ok(value) = serde_json::from_slice(&line) {
                    self.entry(&value);
                }
            }
        }
    }

    fn entry(&mut self, value: &Value) {
        for part in value["message"]["content"].as_array().into_iter().flatten() {
            if part["type"] == "tool_use" {
                self.asked.push_back((part["id"].as_str().unwrap_or_default().into(), format!("{} {}", part["name"].as_str().unwrap_or_default(), part["input"])));
                if self.asked.len() > MAX_ASKED {
                    self.asked.pop_front();
                }
            } else if part["type"] == "tool_result"
                && let Some(at) = self.asked.iter().position(|(id, _)| part["tool_use_id"] == id.as_str())
                && let Some((_, call)) = self.asked.remove(at)
            {
                // As text in quotes each digit counts: another line of a file,
                // or another number in a result, is progress.
                let call = serde_json::json!({ "call": self.redactor.text(&format!("{call} → {}", part["content"])) });
                self.repeats = self.repeat.feed(format!("{call}\n").as_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::works::testing::Temp;

    #[test]
    fn the_same_calls_of_this_run_are_counted_and_no_others() {
        let temp = Temp::new("calls");
        let id = "0a1b2c3d-0000-4000-8000-00000000000a";
        let project = temp.join("projects").join("-work");
        std::fs::create_dir_all(&project).unwrap();
        let path = project.join(format!("{id}.jsonl"));
        let mut n = 0;
        let mut call = |input: &str, result: &str| {
            n += 1;
            let lines = [
                serde_json::json!({ "timestamp": n, "message": { "content": [{ "type": "tool_use", "id": format!("t{n}"), "name": "Read", "input": { "file": input } }] } }),
                serde_json::json!({ "timestamp": n, "message": { "content": [{ "type": "text", "text": "Once more." }, { "type": "tool_result", "tool_use_id": format!("t{n}"), "content": result }] } }),
            ];
            let mut file = std::fs::File::options().create(true).append(true).open(&path).unwrap();
            lines.iter().for_each(|line| writeln!(file, "{line}").unwrap());
        };
        for _ in 0..5 {
            call("a.txt", "key-12345 one");
        }
        let spec = RunSpec { program: "/bin/claude".into(), conversation: Some(id.into()), cwd: "/work".into(), env: vec![("CLAUDE_CONFIG_DIR".into(), temp.display().to_string())], ..RunSpec::default() };
        let mut calls = Calls::new(&spec, Redactor::new(&[("KEY".into(), "key-12345".into())]));
        assert_eq!(calls.look().0, 0, "an earlier run did these");
        for _ in 0..12 {
            call("a.txt", "key-12345 one");
        }
        let (times, line) = calls.look();
        assert!(times == 12 && line.contains("Read") && line.contains("a.txt") && !line.contains("key-12345"), "{times} {line}");
        call("a.txt", "key-12345 two");
        assert_eq!(calls.look().0, 0, "the file is another one now");
        for page in 0..20 {
            call(&format!("a.txt:{page}"), "one");
        }
        assert_eq!(calls.look().0, 0, "another page each time");
        call("b.txt", &"x".repeat(MAX_LINE));
        call("b.txt", &"x".repeat(MAX_LINE));
        assert_eq!(calls.look().0, 0);
        assert!(calls.line.is_empty());
    }
}
