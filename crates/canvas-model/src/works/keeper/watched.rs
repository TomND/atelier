//! The status file: the one of a factory that another program runs (read), and
//! the one of a factory that Atelier runs, for other programs (written). Both
//! are the same format, so one engine can watch the other.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::works::{ControlDoes, FactoryFile, LoopView, RequestView, RunState, RunView, StageView, WaitView, WatchedStatus};

use super::file::inside;
use super::trust::Approval;
use super::{MIN, cut};

/// A status older than this says nothing about now.
pub const OLD_MS: u64 = 15 * MIN;
/// A time so far ahead means that the clocks differ.
pub const AHEAD_MS: u64 = MIN;
/// Entries read from each list.
pub const MAX_LIST: usize = 200;

/// Reads a status file. Unknown fields are ignored; an entry of a list that is
/// not readable is left out and counted.
pub fn read(text: &str) -> Result<WatchedStatus, String> {
    let mut file: Map<String, Value> = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("the status file is not readable: {e}"))?;
    let at_ms = match file.get("at") {
        Some(Value::Number(n)) => n.as_u64().or_else(|| n.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64)),
        Some(Value::String(text)) => canvas_common::paths::parse_rfc3339_ms(text),
        _ => None,
    }
    .ok_or("the status file has no time (`at`)")?;
    let mut more = u32::try_from(file.get("more").and_then(Value::as_u64).unwrap_or(0)).unwrap_or(u32::MAX);
    let mut text = |key: &str| match file.remove(key) {
        Some(Value::String(text)) => cut(&text, 300),
        _ => String::new(),
    };
    let (state, summary) = (text("state"), text("summary"));
    Ok(WatchedStatus {
        at_ms,
        state,
        summary,
        stages: entries::<StageView>(&mut file, "stages", &mut more),
        runs: entries::<RunView>(&mut file, "runs", &mut more),
        waits: entries::<WaitView>(&mut file, "waits", &mut more),
        loops: entries::<LoopView>(&mut file, "loops", &mut more),
        requests: entries::<RequestView>(&mut file, "requests", &mut more),
        more,
    })
}

fn entries<T: DeserializeOwned>(file: &mut Map<String, Value>, key: &str, more: &mut u32) -> Vec<T> {
    let Some(Value::Array(items)) = file.remove(key) else { return Vec::new() };
    let all = items.len();
    let good: Vec<T> = items.into_iter().filter_map(|item| serde_json::from_value(item).ok()).take(MAX_LIST).collect();
    *more = more.saturating_add((all - good.len()) as u32);
    good
}

/// The file's text for `status`: read by [`read`], stable for other programs.
pub fn write(status: &WatchedStatus) -> String {
    #[derive(Serialize)]
    struct File<'a> {
        at: u64,
        state: &'a str,
        summary: &'a str,
        stages: &'a [StageView],
        runs: &'a [RunView],
        waits: &'a [WaitView],
        loops: &'a [LoopView],
        requests: &'a [RequestView],
        #[serde(skip_serializing_if = "crate::works::is_default")]
        more: u32,
    }
    let s = status;
    let file = File { at: s.at_ms, state: &s.state, summary: &s.summary, stages: &s.stages, runs: &s.runs, waits: &s.waits, loops: &s.loops, requests: &s.requests, more: s.more };
    serde_json::to_string_pretty(&file).unwrap_or_default() + "\n"
}

/// What the page says about a watched factory.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WatchedView {
    pub state: RunState,
    pub headline: String,
    pub age_ms: Option<u64>,
}

/// `last`: the last good status; `problem`: why the file of this moment is not
/// readable.
pub fn view(last: Option<&WatchedStatus>, problem: Option<&str>, now_ms: u64) -> WatchedView {
    let Some(last) = last else {
        return WatchedView { state: RunState::Unknown, headline: problem.unwrap_or("No status yet").to_owned(), age_ms: None };
    };
    let age_ms = Some(now_ms.saturating_sub(last.at_ms));
    if last.at_ms > now_ms.saturating_add(AHEAD_MS) {
        return WatchedView { state: RunState::Unknown, headline: "The clocks differ".into(), age_ms };
    }
    if age_ms.is_some_and(|age| age > OLD_MS) {
        return WatchedView { state: RunState::Unknown, headline: "Status is old".into(), age_ms };
    }
    let state = serde_json::from_value(Value::String(last.state.trim().to_lowercase())).unwrap_or_default();
    let headline = if last.summary.is_empty() { last.state.clone() } else { last.summary.clone() };
    WatchedView { state, headline, age_ms }
}

/// What a control does to its one file (relative to the group's folder).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileAct {
    Create(String),
    Delete(String),
}

/// The approved act of the control `id`; a control that is not exactly the
/// approved one is refused.
pub fn control(file: &FactoryFile, approval: &Approval, id: &str) -> Result<FileAct, String> {
    let find = |f: &FactoryFile| f.controls.iter().find(|c| c.id == id).cloned();
    let control = find(file).ok_or_else(|| format!("there is no control `{}`", cut(id, 60)))?;
    if find(&approval.file.base).as_ref() != Some(&control) {
        return Err(format!("the control `{id}` changed and is not approved"));
    }
    let path = inside(&control.file)?;
    match control.does {
        ControlDoes::Create => Ok(FileAct::Create(path)),
        ControlDoes::Delete => Ok(FileAct::Delete(path)),
        ControlDoes::Unknown => Err(format!("the control `{id}` does nothing that this version knows")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::{Control, LoopKind, LoopState};

    const NOW: u64 = 1_800_000_000_000;

    fn status(at_ms: u64) -> WatchedStatus {
        WatchedStatus { at_ms, state: "running".into(), summary: "Two workers".into(), ..WatchedStatus::default() }
    }

    fn full() -> WatchedStatus {
        WatchedStatus {
            stages: vec![StageView { id: "build".into(), name: "Build".into(), running: 1, limit: 2, ..StageView::default() }],
            runs: vec![RunView { id: "r1".into(), title: "Draw the palette".into(), stage: "build".into(), since_ms: NOW - 5, ..RunView::default() }],
            waits: vec![WaitView { id: "APP-2".into(), title: "Round brush".into(), why: "every place is in use".into(), since_ms: NOW - 9 }],
            loops: vec![LoopView { id: "links".into(), name: "Broken links".into(), kind: LoopKind::Watcher, state: LoopState::Late, late_ms: 7, ..LoopView::default() }],
            requests: vec![RequestView { id: "APP-1".into(), title: "A round brush".into(), done: 1, of: 3, ..RequestView::default() }],
            more: 4,
            ..status(NOW)
        }
    }

    #[test]
    fn a_large_status_count_does_not_wrap_to_zero() {
        let status = read(r#"{"at":1,"more":4294967296}"#).unwrap();
        assert_eq!(status.more, u32::MAX);
        assert_eq!(view(Some(&status), None, u64::MAX).state, RunState::Unknown);
    }

    #[test]
    fn sixteen_minutes_is_old() {
        let of = |age: u64| view(Some(&status(NOW - age)), None, NOW);
        assert_eq!((of(16 * MIN).state, of(16 * MIN).headline.as_str(), of(16 * MIN).age_ms), (RunState::Unknown, "Status is old", Some(16 * MIN)));
        assert_eq!((of(14 * MIN).state, of(14 * MIN).headline.as_str()), (RunState::Running, "Two workers"));
    }

    #[test]
    fn a_time_in_the_future_is_unknown() {
        let v = view(Some(&status(NOW + 6 * MIN)), None, NOW);
        assert_eq!((v.state, v.headline.as_str()), (RunState::Unknown, "The clocks differ"));
        assert_eq!(view(Some(&status(NOW + MIN)), None, NOW).state, RunState::Running);
        assert_eq!(view(Some(&status(NOW + MIN + 1)), None, NOW).state, RunState::Unknown);
    }

    #[test]
    fn a_cut_file_keeps_the_last_good_status_and_its_age() {
        let text = write(&full());
        let problem = read(&text[..text.len() / 2]).unwrap_err();
        let v = view(Some(&status(NOW - MIN)), Some(&problem), NOW);
        assert_eq!((v.state, v.age_ms), (RunState::Running, Some(MIN)));
        assert_eq!(view(None, Some(&problem), NOW), WatchedView { headline: problem, ..WatchedView::default() });
    }

    #[test]
    fn unknown_fields_and_states_are_kept_calm() {
        let s = read(r#"{"at":5,"state":"dancing","new":{"a":[1]},"runs":[{"id":"a","new":1},"broken",{"id":"b","state":7}],"loops":"none"}"#).unwrap();
        assert_eq!((s.runs.len(), s.more, s.loops.len()), (2, 1, 0));
        assert_eq!(s.runs[1].state, Some(RunState::Unknown));
        let runs = read(r#"{"at":5,"runs":[{"id":"old"},{"id":"held","state":"held"},{"id":"future","state":{"kind":42}}]}"#).unwrap().runs;
        assert_eq!(runs.iter().map(|r| r.state).collect::<Vec<_>>(), [None, Some(RunState::Held), Some(RunState::Unknown)]);
        assert_eq!(view(Some(&s), None, 6).state, RunState::Unknown);
    }

    #[test]
    fn at_as_number_or_text() {
        assert_eq!(read(r#"{"at":1792526400123}"#).unwrap().at_ms, 1_792_526_400_123);
        assert_eq!(read(r#"{"at":"2026-10-20T20:00:00.123Z"}"#).unwrap().at_ms, 1_792_526_400_123);
        for bad in ["{}", r#"{"at":"soon"}"#, r#"{"at":null}"#, "[]", ""] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn long_lists_are_cut() {
        let runs = vec![r#"{"id":"a"}"#; 10_000].join(",");
        let s = read(&format!(r#"{{"at":1,"runs":[{runs}]}}"#)).unwrap();
        assert_eq!((s.runs.len(), s.more), (200, 9_800));
    }

    #[test]
    fn a_control_needs_the_approved_file() {
        let with = |file: &str| FactoryFile { controls: vec![Control { id: "pause".into(), name: "Pause".into(), file: file.into(), does: ControlDoes::Create }], ..FactoryFile::default() };
        let approve = |f: &FactoryFile| {
            let mut approval = Approval::default();
            approval.file.base = f.clone();
            approval
        };
        let good = with("out/PAUSE");
        assert_eq!(control(&good, &approve(&good), "pause"), Ok(FileAct::Create("out/PAUSE".into())));
        assert!(control(&with("out/OTHER"), &approve(&good), "pause").is_err());
        assert!(control(&good, &Approval::default(), "pause").is_err());
        let outside = with("../PAUSE");
        assert!(control(&outside, &approve(&outside), "pause").is_err());
    }

    #[test]
    fn what_atelier_writes_atelier_can_watch() {
        assert_eq!(read(&write(&full())).unwrap(), full());
        assert_eq!(read(&write(&status(3))).unwrap(), status(3));
    }

    #[test]
    fn the_status_format_is_stable() {
        assert_eq!(write(&full()), include_str!("testdata/status.json").replace("\r\n", "\n"));
    }
}
