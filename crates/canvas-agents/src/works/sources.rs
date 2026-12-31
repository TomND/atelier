//! One list of loops from four sources: the loops of factories, passive
//! agents, automations, and system tasks that the person connected. Only a
//! view: each source keeps its own engine. Nothing is read here; the caller
//! gives what it read (the system's scheduler can be slow).

use std::collections::BTreeMap;

use canvas_model::automation::{Automation, TaskInfo, format_ms};
use canvas_model::bus::{PassiveSpec, PassiveState};
use canvas_model::works::keeper::loops::{Timing, freedom, grace, state};
use canvas_model::works::keeper::spec::EngineFile;
use canvas_model::works::keeper::when::{Cron, parse_local};
use canvas_model::works::keeper::{Clock, MIN};
use canvas_model::works::{BrokenLoop, ConnectedTask, LoopAct, LoopRecord, LoopResult, LoopSource, LoopSpec, LoopState, LoopView, LoopWord};

use super::Registration;

/// The page shows so many results and numbers of a loop.
const HISTORY: usize = 30;
const NUMBERS: usize = 60;

/// One factory: its file, and what the Keeper keeps about its loops.
pub type FactoryLoops<'a> = (&'a Registration, &'a EngineFile, &'a BTreeMap<String, LoopRecord>);

/// What the caller read.
#[derive(Clone, Copy)]
pub struct Input<'a> {
    pub factories: &'a [FactoryLoops<'a>],
    pub passive: &'a [PassiveSpec],
    /// By [`PassiveSpec::key`].
    pub passive_state: &'a BTreeMap<String, PassiveState>,
    pub automations: &'a [Automation],
    /// The system's tasks by name.
    pub tasks: &'a BTreeMap<String, TaskInfo>,
    pub connected: &'a [ConnectedTask],
    pub now_ms: u64,
    pub offset_min: i32,
}

pub fn list(input: &Input) -> Vec<LoopView> {
    let mut out = Vec::new();
    for (registration, file, records) in input.factories {
        out.extend(file.base.loops.iter().map(|spec| of_factory(input, &registration.key, spec, records.get(&spec.id))));
        out.extend(file.base.broken_loops.iter().map(|broken| of_broken(&registration.key, broken)));
    }
    out.extend(input.passive.iter().map(|spec| of_passive(input, spec)));
    out.extend(input.automations.iter().map(|automation| {
        let connected = input.connected.iter().find(|task| is_task_of(automation, task));
        of_automation(input, automation, connected)
    }));
    let shown = |task: &ConnectedTask| input.automations.iter().any(|automation| is_task_of(automation, task));
    out.extend(input.connected.iter().filter(|task| !shown(task)).map(|task| of_task(input, task)));
    out
}

/// Whether the system runs the automation as this task.
fn is_task_of(automation: &Automation, task: &ConnectedTask) -> bool {
    automation.factory.as_ref().and_then(|live| live.task.as_ref()).is_some_and(|live| live.name == task.name)
}

/// Fills the state of `view` and how late it is.
fn timed(view: &mut LoopView, timing: Timing, now_ms: u64) {
    view.state = state(&timing, now_ms);
    view.grace_ms = timing.grace_ms;
    view.last_ms = timing.last_ms.unwrap_or_default();
    if let (LoopState::Late | LoopState::Missed, Some(due)) = (view.state, timing.due_ms) {
        view.late_ms = now_ms.saturating_sub(due);
        if view.state == LoopState::Missed {
            view.missed = timing.interval_ms.filter(|every| *every > 0).map_or(1, |every| (view.late_ms / every + 1).min(9_999) as u32);
        }
    }
}

fn pause_or_resume(paused: bool) -> LoopAct {
    if paused { LoopAct::Resume } else { LoopAct::Pause }
}

fn of_factory(input: &Input, key: &str, spec: &LoopSpec, record: Option<&LoopRecord>) -> LoopView {
    let none = LoopRecord::default();
    let record = record.unwrap_or(&none);
    let clock = Clock { wall_ms: input.now_ms, mono_ms: 0, offset_min: input.offset_min };
    let cron = spec.cron.as_deref().and_then(|text| Cron::parse(text).ok());
    // A loop that never ran has missed nothing.
    let due_ms = record.last_ms.and_then(|last| match (&cron, spec.every_ms) {
        (Some(cron), _) => {
            let slot = cron.due(Some(record.last_slot.as_str()).filter(|slot| !slot.is_empty()), &clock)?;
            u64::try_from(parse_local(&slot)? - i64::from(input.offset_min) * MIN as i64).ok()
        }
        (None, Some(every)) => Some(last.saturating_add(every)),
        (None, None) => None,
    });
    let last = record.results.last();
    let mut view = LoopView {
        id: format!("factory:{key}/{}", spec.id),
        name: if spec.name.is_empty() { spec.id.clone() } else { spec.name.clone() },
        source: LoopSource::Factory,
        kind: spec.kind,
        schedule: match (&spec.cron, spec.every_ms, &spec.event) {
            (Some(cron), ..) => format!("cron {cron}"),
            (_, Some(every), _) => format!("every {}", format_ms(every)),
            (.., Some(event)) => format!("on {event}"),
            _ => String::new(),
        },
        why: spec.why.clone(),
        next_ms: match (&cron, spec.every_ms) {
            _ if record.paused => 0,
            (Some(cron), _) => cron.next_ms(&clock).unwrap_or_default(),
            (None, Some(every)) => record.last_ms.map_or(input.now_ms, |last| last.saturating_add(every).max(input.now_ms)),
            (None, None) => 0,
        },
        freedom: freedom(record),
        history: newest(&record.results, HISTORY),
        numbers: newest(&record.numbers, NUMBERS).into_iter().map(|(_, number)| number).collect(),
        last: last.map(|result| result.line.clone()).unwrap_or_default(),
        keep_it: record.keep_asked,
        ..LoopView::default()
    };
    let timing = Timing {
        paused: record.paused,
        event: spec.event.is_some(),
        interval_ms: spec.every_ms,
        grace_ms: grace(spec.every_ms.unwrap_or_default(), spec.grace_ms),
        due_ms,
        last_ms: record.last_ms,
        last_failed: last.is_some_and(|result| result.word == LoopWord::Failed),
    };
    timed(&mut view, timing, input.now_ms);
    view.can = vec![LoopAct::Run, pause_or_resume(record.paused), LoopAct::Retire];
    view.can.extend((view.freedom < 3).then_some(LoopAct::Up));
    view.can.extend((view.freedom > 1).then_some(LoopAct::Down));
    view.can.extend(record.keep_asked.then_some(LoopAct::Keep));
    view
}

fn newest<T: Clone>(all: &[T], max: usize) -> Vec<T> {
    all[all.len().saturating_sub(max)..].to_vec()
}

/// A loop with an error in the file: only it does not run.
fn of_broken(key: &str, broken: &BrokenLoop) -> LoopView {
    LoopView {
        id: format!("factory:{key}/{}", broken.id),
        name: broken.id.clone(),
        source: LoopSource::Factory,
        state: LoopState::Failed,
        last: format!("Line {} of factory.yaml: {}", broken.line, broken.why),
        ..LoopView::default()
    }
}

fn of_passive(input: &Input, spec: &PassiveSpec) -> LoopView {
    let none = PassiveState::default();
    let seen = input.passive_state.get(&spec.key).unwrap_or(&none);
    let interval_ms = (spec.every_minutes > 0).then(|| u64::from(spec.every_minutes) * MIN);
    let schedule = match (interval_ms, spec.daily_at.as_str()) {
        (Some(every), "") => format!("every {}", format_ms(every)),
        (Some(every), at) => format!("every {} and daily at {at}", format_ms(every)),
        (None, "") => spec.subscribe.first().map_or_else(|| "on messages".to_owned(), |_| format!("on {}", spec.subscribe.join(", "))),
        (None, at) => format!("daily at {at}"),
    };
    let last = |ms: u64| (ms > 0).then_some(ms);
    // Its timer has its own time: a run on an event does not move it.
    let due_ms = interval_ms.and_then(|every| last(seen.last_every_ms).map(|last| last + every));
    let mut view = LoopView {
        id: format!("passive:{}", spec.key),
        name: spec.name.clone(),
        source: LoopSource::Passive,
        schedule,
        next_ms: due_ms.filter(|_| !spec.paused).unwrap_or_default(),
        last: if seen.last_error.is_empty() { seen.headline.clone() } else { seen.last_error.clone() },
        can: vec![LoopAct::Run, pause_or_resume(spec.paused)],
        ..LoopView::default()
    };
    let timing = Timing {
        paused: spec.paused,
        event: interval_ms.is_none(),
        interval_ms,
        grace_ms: grace(interval_ms.unwrap_or_default(), None),
        due_ms,
        last_ms: last(seen.last_run_ms),
        last_failed: seen.failures > 0,
    };
    timed(&mut view, timing, input.now_ms);
    view
}

fn time(text: &str) -> Option<u64> {
    canvas_common::paths::parse_rfc3339_ms(text).filter(|ms| *ms > 0)
}

fn of_automation(input: &Input, automation: &Automation, connected: Option<&ConnectedTask>) -> LoopView {
    // Newest first in an automation, oldest first in a loop.
    let history: Vec<LoopResult> = automation.runs.iter().take(HISTORY).filter_map(|run| {
        let at_ms = time(&run.started_at)?;
        let word = if is_failed(&run.status) { LoopWord::Failed } else { LoopWord::Unknown };
        Some(LoopResult { at_ms, took_ms: time(&run.completed_at).map_or(0, |end| end.saturating_sub(at_ms)), word, line: run.error.clone(), number: None })
    }).collect::<Vec<_>>().into_iter().rev().collect();
    let next = time(&automation.next_run_at);
    let interval_ms = connected.and_then(|task| task.every_ms);
    let mut view = LoopView {
        id: format!("automation:{}", automation.key),
        name: connected.map(|task| task.title.clone()).filter(|title| !title.is_empty()).unwrap_or_else(|| automation.name.clone()),
        source: LoopSource::Automation,
        schedule: automation.schedule.clone(),
        why: connected.map(|task| task.why.clone()).unwrap_or_default(),
        next_ms: next.filter(|_| automation.enabled).unwrap_or_default(),
        last: automation.runs.first().map(|run| if run.error.is_empty() { run.status.clone() } else { run.error.clone() }).unwrap_or_default(),
        can: automation.toggleable.then(|| pause_or_resume(!automation.enabled)).into_iter().collect(),
        history,
        ..LoopView::default()
    };
    let timing = Timing {
        paused: !automation.enabled,
        event: false,
        interval_ms,
        grace_ms: grace(interval_ms.unwrap_or_default(), connected.and_then(|task| task.grace_ms)),
        // Its scheduler says when; a time in the past did not happen.
        due_ms: next,
        last_ms: time(&automation.last_run_at),
        last_failed: is_failed(automation.last_status()),
    };
    timed(&mut view, timing, input.now_ms);
    view
}

fn is_failed(status: &str) -> bool {
    ["failed", "error", "timed_out", "timeout"].iter().any(|word| status.eq_ignore_ascii_case(word))
}

/// `SCHED_S_TASK_READY` to `SCHED_S_TASK_QUEUED`: states and no failures.
const NOT_FAILED: std::ops::RangeInclusive<i32> = 0x0004_1300..=0x0004_1325;

fn of_task(input: &Input, connected: &ConnectedTask) -> LoopView {
    let task = input.tasks.get(&connected.name);
    let last_ms = task.map(|task| task.last_run_ms).filter(|ms| *ms > 0);
    let mut view = LoopView {
        id: format!("task:{}", connected.name),
        name: if connected.title.is_empty() { connected.name.clone() } else { connected.title.clone() },
        source: LoopSource::System,
        schedule: connected.every_ms.map(|every| format!("every {}", format_ms(every))).unwrap_or_default(),
        why: connected.why.clone(),
        next_ms: task.filter(|task| task.enabled).map(|task| task.next_run_ms).unwrap_or_default(),
        ..LoopView::default()
    };
    let last_failed = task.is_some_and(|task| last_ms.is_some() && task.last_result != 0 && !NOT_FAILED.contains(&task.last_result));
    let timing = Timing {
        paused: task.is_some_and(|task| !task.enabled),
        event: false,
        interval_ms: connected.every_ms,
        grace_ms: grace(connected.every_ms.unwrap_or_default(), connected.grace_ms),
        due_ms: connected.every_ms.and_then(|every| last_ms.map(|last| last.saturating_add(every))),
        last_ms,
        last_failed,
    };
    timed(&mut view, timing, input.now_ms);
    match task {
        None => {
            view.state = LoopState::Missed;
            view.last = "The system has no task of this name.".into();
        }
        Some(task) if last_failed => view.last = format!("It ended with code {}.", task.last_result),
        Some(_) => {}
    }
    view
}

#[cfg(test)]
mod tests {
    use super::*;
    use canvas_model::automation::{Live, Run};
    use canvas_model::works::keeper::HOUR;

    const NOW: u64 = 1_800_000_000_000;

    #[derive(Default)]
    struct All {
        file: EngineFile,
        records: BTreeMap<String, LoopRecord>,
        passive: Vec<PassiveSpec>,
        passive_state: BTreeMap<String, PassiveState>,
        automations: Vec<Automation>,
        tasks: BTreeMap<String, TaskInfo>,
        connected: Vec<ConnectedTask>,
    }

    impl All {
        fn list(&self) -> Vec<LoopView> {
            let registration = Registration { key: "todo-bot-1".into(), ..Registration::default() };
            list(&Input {
                factories: &[(&registration, &self.file, &self.records)],
                passive: &self.passive,
                passive_state: &self.passive_state,
                automations: &self.automations,
                tasks: &self.tasks,
                connected: &self.connected,
                now_ms: NOW,
                offset_min: 60,
            })
        }

        fn one(&self) -> LoopView {
            let mut all = self.list();
            assert_eq!(all.len(), 1, "{all:?}");
            all.remove(0)
        }
    }

    fn hourly(id: &str) -> LoopSpec {
        LoopSpec { id: id.into(), why: "The list grows.".into(), every_ms: Some(HOUR), ..LoopSpec::default() }
    }

    fn ran(ago: u64) -> LoopRecord {
        LoopRecord { last_ms: Some(NOW - ago), results: vec![LoopResult { at_ms: NOW - ago, word: LoopWord::Found, line: "2 old todos".into(), ..LoopResult::default() }], ..LoopRecord::default() }
    }

    fn automation(name: &str) -> Automation {
        let task = TaskInfo { name: format!("\\Tasks\\{name}"), enabled: true, ..TaskInfo::default() };
        Automation { key: format!("task:{name}"), name: name.into(), enabled: true, schedule: "daily 08:00".into(), factory: Some(Box::new(Live { task: Some(task), ..Live::default() })), ..Automation::default() }
    }

    fn connected(name: &str) -> ConnectedTask {
        ConnectedTask { name: name.into(), title: "Backup".into(), why: "The disk can break.".into(), every_ms: Some(HOUR), grace_ms: None }
    }

    #[test]
    fn four_sources_one_list() {
        let mut all = All { passive: vec![PassiveSpec { key: "p1".into(), name: "Triage".into(), every_minutes: 30, ..PassiveSpec::default() }], automations: vec![automation("brief")], connected: vec![connected("backup")], ..All::default() };
        all.file.base.loops = vec![hourly("tidy")];
        all.records.insert("tidy".into(), ran(MIN));
        all.tasks.insert("backup".into(), TaskInfo { name: "backup".into(), enabled: true, last_run_ms: NOW - MIN, ..TaskInfo::default() });
        let list = all.list();
        assert_eq!(list.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["factory:todo-bot-1/tidy", "passive:p1", "automation:task:brief", "task:backup"]);
        assert_eq!(list.iter().map(|l| l.source).collect::<Vec<_>>(), [LoopSource::Factory, LoopSource::Passive, LoopSource::Automation, LoopSource::System]);
        assert_eq!((list[0].state, list[0].last.as_str(), list[0].schedule.as_str(), list[0].next_ms), (LoopState::OnTime, "2 old todos", "every 1h", NOW - MIN + HOUR));
        assert_eq!((list[3].state, list[3].name.as_str(), list[3].why.as_str()), (LoopState::OnTime, "Backup", "The disk can break."));
    }

    #[test]
    fn a_late_loop_a_missed_one_and_one_that_never_ran() {
        let mut all = All::default();
        all.file.base.loops = vec![hourly("tidy")];
        assert_eq!((all.one().state, all.one().missed), (LoopState::New, 0));
        all.records.insert("tidy".into(), ran(HOUR + 5 * MIN));
        assert_eq!((all.one().state, all.one().late_ms), (LoopState::Late, 5 * MIN));
        all.records.insert("tidy".into(), ran(4 * HOUR));
        assert_eq!((all.one().state, all.one().missed), (LoopState::Missed, 4));
        // The same with a planned time: each full hour of local time.
        all.file.base.loops = vec![LoopSpec { every_ms: None, cron: Some("0 * * * *".into()), ..hourly("tidy") }];
        // NOW is 08:00 UTC, so the slot of 09:00 local time is due since this minute.
        let record = all.records.get_mut("tidy").unwrap();
        record.last_slot = "2027-01-15T08:00".into();
        assert_eq!((all.one().state, all.one().next_ms), (LoopState::OnTime, NOW + HOUR));
        all.records.get_mut("tidy").unwrap().last_slot = "2027-01-15T09:00".into();
        assert_eq!((all.one().state, all.one().late_ms), (LoopState::OnTime, 0));
    }

    #[test]
    fn a_connected_task_that_is_also_an_automation_shows_once() {
        let all = All { automations: vec![automation("backup")], connected: vec![connected("\\Tasks\\backup")], ..All::default() };
        let one = all.one();
        assert_eq!((one.id.as_str(), one.name.as_str(), one.why.as_str()), ("automation:task:backup", "Backup", "The disk can break."));
    }

    #[test]
    fn an_unconnected_system_task_is_not_listed() {
        let tasks = [("updater".to_owned(), TaskInfo { name: "updater".into(), enabled: true, ..TaskInfo::default() })].into();
        assert_eq!(All { tasks, ..All::default() }.list(), []);
    }

    #[test]
    fn a_passive_agent_without_a_timer_is_an_event_loop() {
        let mut all = All { passive: vec![PassiveSpec { key: "p1".into(), subscribe: vec!["pr.*".into()], ..PassiveSpec::default() }], ..All::default() };
        all.passive_state.insert("p1".into(), PassiveState { last_run_ms: NOW - 900 * HOUR, last_every_ms: 1, ..PassiveState::default() });
        assert_eq!((all.one().state, all.one().schedule.as_str(), all.one().next_ms), (LoopState::OnTime, "on pr.*", 0));
    }

    #[test]
    fn a_paused_source_is_paused() {
        let mut all = All {
            passive: vec![PassiveSpec { key: "p1".into(), paused: true, every_minutes: 1, ..PassiveSpec::default() }],
            automations: vec![Automation { enabled: false, toggleable: true, ..automation("brief") }],
            connected: vec![connected("backup")],
            ..All::default()
        };
        all.file.base.loops = vec![hourly("tidy")];
        all.records.insert("tidy".into(), LoopRecord { paused: true, ..ran(90 * HOUR) });
        all.tasks.insert("backup".into(), TaskInfo { enabled: false, last_run_ms: 5, last_result: 1, ..TaskInfo::default() });
        let list = all.list();
        assert!(list.len() == 4 && list.iter().all(|l| l.state == LoopState::Paused && l.next_ms == 0), "{list:?}");
        assert!(list[..3].iter().all(|l| l.can.contains(&LoopAct::Resume) && !l.can.contains(&LoopAct::Pause)));
    }

    #[test]
    fn a_broken_loop_shows_failed_with_its_line() {
        let mut all = All::default();
        all.file.base.broken_loops = vec![BrokenLoop { id: "tidy".into(), line: 12, why: "it has no `why`".into() }];
        let one = all.one();
        assert_eq!((one.state, one.last.as_str()), (LoopState::Failed, "Line 12 of factory.yaml: it has no `why`"));
        assert!(one.can.is_empty(), "nothing to run");
    }

    #[test]
    fn a_task_that_is_gone_is_missed() {
        let mut all = All { connected: vec![connected("backup")], ..All::default() };
        assert_eq!(all.one().state, LoopState::Missed);
        all.tasks.insert("backup".into(), TaskInfo { enabled: true, last_run_ms: NOW - MIN, last_result: 3, ..TaskInfo::default() });
        assert_eq!((all.one().state, all.one().last.as_str()), (LoopState::Failed, "It ended with code 3."));
        all.tasks.get_mut("backup").unwrap().last_result = 0x0004_1301;
        assert_eq!(all.one().state, LoopState::OnTime, "it runs now");
    }

    #[test]
    fn a_failed_automation_shows_its_error() {
        let run = Run { status: "failed".into(), started_at: "2026-12-20T08:00:00Z".into(), completed_at: "2026-12-20T08:01:00Z".into(), error: "exit code 2".into(), ..Run::default() };
        let all = All { automations: vec![Automation { last_run_at: run.started_at.clone(), runs: vec![run], ..automation("brief") }], ..All::default() };
        let one = all.one();
        assert_eq!((one.state, one.last.as_str(), one.history[0].took_ms), (LoopState::Failed, "exit code 2", MIN));
    }
}
