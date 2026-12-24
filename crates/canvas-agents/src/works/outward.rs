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
    /// When, and the text without its time.
    written: Option<(u64, String)>,
}

impl StatusFile {
    /// `dir`: the files of the factory.
    pub fn new(dir: &Path) -> StatusFile {
        StatusFile { path: dir.join("status.json"), written: None }
    }

    /// `Ok(false)`: nothing is due.
    pub fn write(&mut self, status: &WatchedStatus, now_ms: u64) -> io::Result<bool> {
        let same = watched::write(&WatchedStatus { at_ms: 0, ..status.clone() });
        // Also after the clock went back.
        if self.written.as_ref().is_some_and(|(at, text)| *text == same && now_ms.abs_diff(*at) < EVERY_MS) {
            return Ok(false);
        }
        canvas_sys::fs::write_private(&self.path, watched::write(&WatchedStatus { at_ms: now_ms, ..status.clone() }).as_bytes())?;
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
