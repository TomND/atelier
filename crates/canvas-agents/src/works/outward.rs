//! What a factory tells other programs: its status file, which another engine
//! can watch, and alerts through an approved program.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use canvas_model::works::WatchedStatus;
use canvas_model::works::keeper::spec::{AlertKind, AlertSpec};
use canvas_model::works::keeper::watched;

use super::messages::safe;

const EVERY_MS: u64 = 60_000;

/// `<home>/works/<key>/status.json`: written each minute and after a change.
pub struct StatusFile {
    path: PathBuf,
    /// When, and the facts without heartbeat times.
    written: Option<(u64, WatchedStatus)>,
}

impl StatusFile {
    /// `dir`: the files of the factory.
    pub fn new(dir: &Path) -> StatusFile {
        StatusFile { path: dir.join("status.json"), written: None }
    }

    /// `Ok(false)`: nothing is due.
    pub fn write(&mut self, status: &WatchedStatus, now_ms: u64) -> io::Result<bool> {
        let mut same = WatchedStatus { at_ms: 0, ..status.clone() };
        for run in &mut same.runs { run.seen_ms = 0; }
        // Also after the clock went back.
        if self.written.as_ref().is_some_and(|(at, last)| *last == same && now_ms.abs_diff(*at) < EVERY_MS) {
            return Ok(false);
        }
        let mut snapshot = WatchedStatus { at_ms: now_ms, ..status.clone() };
        // Match the reader's bounds. Shrink only the tail and keep the count
        // even when a status has unusually long multi-byte titles.
        let mut keep = snapshot.runs.len().min(watched::MAX_LIST);
        let text = loop {
            snapshot.more = status.more.saturating_add((status.runs.len() - keep) as u32);
            snapshot.runs.truncate(keep);
            let text = watched::write(&snapshot);
            if text.len() <= canvas_model::works::keeper::file::MAX_BYTES { break text; }
            if keep == 0 { return Err(io::Error::other("the status is too large to watch")); }
            keep /= 2;
        };
        canvas_sys::fs::write_private(&self.path, text.as_bytes())?;
        self.written = Some((now_ms, same));
        Ok(true)
    }
}

/// Runs the program of an alert; the text is JSON on its standard input,
/// without paths of this computer, as in each message. The
/// error is one line for Health. When it repeats is for the core to say.
pub fn alert(dir: &Path, spec: &AlertSpec, cwd: &Path, factory: &str, kind: AlertKind, text: &str) -> Result<(), String> {
    let input = serde_json::json!({ "factory": safe(factory), "kind": kind, "text": safe(text) }).to_string();
    super::small::run_known(dir, &spec.run.program, cwd, &input, Duration::from_millis(spec.run.limit_ms.max(1_000))).map(drop).map_err(|failed| failed.why)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;

    #[test]
    fn the_status_file_is_what_atelier_can_watch() {
        let temp = Temp::new("status");
        let mut file = StatusFile::new(&temp);
        let mut status = WatchedStatus { state: "running".into(), summary: "2 steps".into(), ..WatchedStatus::default() };
        assert!(file.write(&status, 1_000).unwrap());
        let read = || watched::read(&std::fs::read_to_string(temp.join("status.json")).unwrap()).unwrap();
        assert_eq!((read().at_ms, read().state, read().summary), (1_000, "running".into(), "2 steps".into()));
        // New each minute and after a change.
        assert!(!file.write(&status, 60_999).unwrap());
        assert!(file.write(&status, 61_000).unwrap());
        status.summary = "1 step".into();
        assert!(file.write(&status, 61_001).unwrap());
        assert_eq!(read().summary, "1 step");
        assert!(file.write(&status, 0).unwrap(), "the clock went back");
    }

    #[test]
    fn a_large_roster_stays_readable_and_reports_omissions() {
        let temp = Temp::new("status-many");
        let mut file = StatusFile::new(&temp);
        let runs = (0..500).map(|n| canvas_model::works::RunView { id: format!("r{n}"), title: "界".repeat(500), ..Default::default() }).collect();
        file.write(&WatchedStatus { runs, ..Default::default() }, 1).unwrap();
        let text = super::super::world::read_text(&temp.join("status.json")).unwrap();
        let read = watched::read(&text).unwrap();
        assert_eq!(read.runs[0].id, "r0");
        assert_eq!(read.runs.len() + read.more as usize, 500);
    }

    #[test]
    fn heartbeats_do_not_rewrite_the_status_on_every_tick() {
        let temp = Temp::new("status-beat");
        let mut file = StatusFile::new(&temp);
        let mut status = WatchedStatus { runs: vec![canvas_model::works::RunView { id: "r1".into(), seen_ms: 1, ..Default::default() }], ..Default::default() };
        assert!(file.write(&status, 1).unwrap());
        status.runs[0].seen_ms = 2;
        assert!(!file.write(&status, 2).unwrap());
        status.runs[0].id = "r2".into();
        assert!(file.write(&status, 3).unwrap());
        status.runs.clear();
        assert!(file.write(&status, 4).unwrap());
    }

    #[test]
    fn a_status_that_cannot_be_written_is_tried_again() {
        let temp = Temp::new("status-full");
        let mut file = StatusFile::new(&temp.join("gone"));
        assert!(file.write(&WatchedStatus::default(), 1).is_err());
        std::fs::create_dir(temp.join("gone")).unwrap();
        assert!(file.write(&WatchedStatus::default(), 2).unwrap());
    }

    /// `sh` is on each Unix system; the runner tests start real programs on Windows.
    #[cfg(unix)]
    #[test]
    fn an_alert_goes_by_standard_input() {
        use canvas_model::works::keeper::spec::Program;
        let temp = Temp::new("alert");
        let script = "cat > said.txt; printf '%s\\n' \"$@\" > args.txt";
        let spec = |script: &str, limit_ms: u64| AlertSpec { run: Program { program: ["/bin/sh", "-c", script, "sh", "one"].map(str::to_owned).to_vec(), limit_ms }, ..AlertSpec::default() };
        let text = "\"; rm -rf x --flag\n$(id)";
        alert(&temp, &spec(script, 5_000), &temp, "Paint app", AlertKind::Wrong, text).unwrap();
        let said: serde_json::Value = serde_json::from_slice(&std::fs::read(temp.join("said.txt")).unwrap()).unwrap();
        assert_eq!((said["text"].as_str(), said["kind"].as_str(), said["factory"].as_str()), (Some(text), Some("wrong"), Some("Paint app")));
        assert_eq!(std::fs::read_to_string(temp.join("args.txt")).unwrap(), "one\n");
        let failed = alert(&temp, &spec("echo first >&2; echo no network >&2; exit 3", 5_000), &temp, "Paint app", AlertKind::Wrong, text).unwrap_err();
        assert!(failed.contains("no network") && failed.lines().count() == 1, "{failed}");
        let hung = alert(&temp, &spec("sleep 30", 1_000), &temp, "Paint app", AlertKind::Wrong, text).unwrap_err();
        assert!(hung.contains("did not end"), "{hung}");
    }
}
