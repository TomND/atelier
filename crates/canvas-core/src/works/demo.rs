//! Three invented factories: the demo canvas's page, and the example pages
//! of the snapshots (a normal morning, an empty new factory, an old status,
//! nothing to do, everything wrong). Every time is fixed.

use canvas_model::works::*;

const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;
const DAY: u64 = 24 * HOUR;
/// The service's clock on every example page.
pub const NOW: u64 = 1_798_000_000_000;

/// The canvas of the demo: "Paint app" on a normal morning, "Todo bot" just
/// made, "Weekly digest" run by a program of its own.
pub fn page() -> WorksPage {
    of(vec![handover(), todo_bot(), digest()])
}

/// A managed page, with the same subject and results as the older example.
pub fn handover() -> FactoryPage {
    let mut page = paint_app();
    for request in &mut page.requests { request.goal = page.goals[0].id.clone(); }
    let mut digest = reading::Digest {
        done: 1, next: vec!["Zoom with the wheel".into(), "Measure startup time".into()],
        blocked: vec!["SVG export needs your format choice".into()], blocked_total: 1, ..Default::default()
    };
    for result in &page.handled { digest.event(result.at_ms, result.text.clone(), false, String::new()); }
    digest.event(ago(5 * HOUR), "Link audit: 2 checks found nothing new".into(), true, String::new());
    page.reading = Some(digest);
    page
}

/// A page with these factories.
pub fn of(factories: Vec<FactoryPage>) -> WorksPage {
    WorksPage { sent_ms: NOW, factories, ..Default::default() }
}

/// An answer in the demo stays in its window. False: not an answer.
pub(super) fn answer(app: &mut crate::app::App, op: &Op) -> bool {
    let (factory, given) = match op {
        Op::Answer { factory, need, choice, .. } => (factory, vec![(need, *choice)]),
        Op::AnswerLines { factory, lines, .. } => (factory, lines.iter().map(|line| (&line.need, line.choice)).collect()),
        _ => return false,
    };
    let Some(page) = app.works.page.as_mut().and_then(|p| p.factories.iter_mut().find(|f| f.id == *factory)) else { return false };
    if !given.iter().any(|(need, _)| page.need(need).is_some()) {
        return false;
    }
    for (need, choice) in given {
        let Some(asked) = page.need(need).cloned() else { continue };
        for list in &mut page.needs {
            list.lines.retain(|line| line.id != *need);
        }
        let before = page.needs.len();
        page.needs.retain(|n| n.id != *need && !(n.id.starts_with("list:") && n.lines.is_empty()));
        page.needs_total = page.needs_total.saturating_sub((before - page.needs.len()) as u32);
        let answer = asked.choices.get(usize::from(choice)).cloned().unwrap_or_default();
        page.answered.insert(0, AnsweredView { id: asked.id, title: asked.title, answer, at_ms: NOW, undo: false });
    }
    app.notify("Answered in the demo: nothing is sent.", false);
    app.side_rows_key = 0;
    true
}

fn ago(ms: u64) -> u64 {
    NOW - ms
}

fn note(id: &str, words: &str, state: NoteState, more: impl FnOnce(&mut NoteView)) -> NoteView {
    let mut note = NoteView { id: id.into(), todo: format!("PA-{id}"), rev: 1, words: words.into(), state, build: "1.9.4".into(), ..Default::default() };
    more(&mut note);
    note
}

fn done(text: &str, state: DoneState, proof: &str) -> GoalLine {
    GoalLine { text: text.into(), state, proof: proof.into() }
}

fn stage(name: &str, running: u32, limit: u32, waiting: u32, failed: u32, today: u32) -> StageView {
    StageView { id: name.to_lowercase(), name: name.into(), running, limit, waiting, failed, today, full: limit > 0 && running >= limit && waiting > limit }
}

fn run(id: &str, title: &str, stage: &str, mins: u64) -> RunView {
    RunView { id: id.into(), title: title.into(), stage: stage.into(), agent: "claude".into(), since_ms: ago(mins * MIN), seen_ms: ago(MIN / 2), tries: 1, of: 3, ..Default::default() }
}

/// The last results of a loop: `■` found, `□` nothing, `!` failed.
fn history(words: &str) -> Vec<LoopResult> {
    let word = |c| match c {
        '■' => LoopWord::Found,
        '□' => LoopWord::Nothing,
        '!' => LoopWord::Failed,
        _ => LoopWord::Unknown,
    };
    let n = words.chars().count() as u64;
    words.chars().enumerate().map(|(i, c)| LoopResult { at_ms: ago((n - i as u64) * DAY), word: word(c), ..Default::default() }).collect()
}

fn link(name: &str, state: LinkState, note: &str) -> LinkView {
    LinkView { name: name.into(), state, note: note.into(), seen_ms: ago(20_000), old_after_ms: 2 * MIN }
}

/// A normal morning: three notes are ready, one question waits, one loop did
/// not run, the check is full.
pub fn paint_app() -> FactoryPage {
    let loop_ = |id: &str, name: &str, kind: LoopKind, state: LoopState| LoopView {
        id: id.into(),
        name: name.into(),
        source: LoopSource::Factory,
        kind,
        state,
        can: vec![LoopAct::Run, LoopAct::Pause, LoopAct::Retire, LoopAct::Up],
        ..Default::default()
    };
    FactoryPage {
        id: "paint-app-0123456789ab".into(),
        group: "g-paint".into(),
        name: "Paint app".into(),
        source: PageSource::Engine,
        folder: r"C:\work\paint".into(),
        state: RunState::Running,
        summary: "It worked all night.".into(),
        rounds: vec![RoundView {
            id: "r2".into(),
            title: "Monday".into(),
            started_ms: ago(16 * HOUR),
            build: "1.9.4".into(),
            notes: vec![
                note("031", "The brush size keeps its value", NoteState::Ready, |n| n.try_it = "Change the size, then start the app again.".into()),
                note("032", "Undo works after a save", NoteState::Ready, |n| n.try_it = "Draw, save, then press Ctrl+Z.".into()),
                note("033", "The canvas opens at 100 %", NoteState::Ready, |n| n.try_it = "Open a large picture.".into()),
                note("034", "The export needs SVG", NoteState::Question, |n| n.need = "ask-7".into()),
                note("035", "The dark theme hides the grid", NoteState::InWork, |n| n.stage = "Build".into()),
                note("036", "The color picker closes too early", NoteState::InWork, |n| n.stage = "Check".into()),
                note("037", "Zoom with the wheel is too fast", NoteState::InWork, |n| n.stage = "Plan".into()),
                note("038", "The save button is too small", NoteState::Accepted, |_| ()),
            ],
            total: 8,
        }],
        ready: vec![ReadyView { id: "PA-019".into(), rev: 4, title: "Layers can have names".into(), try_it: "Double-click a layer.".into(), goal: "PA-001".into(), undo: true, ..Default::default() }],
        ready_total: 1,
        needs: vec![NeedView {
            id: "ask-7".into(),
            rev: 1,
            kind: NeedKind::Decide,
            title: "Export format: PNG only, or also SVG?".into(),
            reason: "The library for SVG adds 2 MB to the app.".into(),
            choices: vec!["PNG only".into(), "Both".into()],
            recommended: Some(1),
            no_answer: "PNG only stays.".into(),
            undo: true,
            by: "Build".into(),
            at_ms: ago(2 * HOUR),
            goal: "PA-001".into(),
            todo: "PA-034".into(),
            round: "r2".into(),
            holds_up: 2,
            ..Default::default()
        }],
        needs_total: 1,
        answered: vec![AnsweredView { id: "ask-6".into(), title: "Icon set".into(), answer: "Outline".into(), at_ms: ago(3 * HOUR), undo: true }],
        wrong: vec![WrongView { id: "w1".into(), text: "The nightly check did not run".into(), right: "again in 2h".into(), at_ms: ago(5 * HOUR), target: PageTarget::Loop { id: "nightly".into() } }],
        wrong_total: 1,
        handled: vec![
            HandledView { id: "h1".into(), text: "Two broken tests repaired".into(), proof: "a repair, with a test".into(), at_ms: ago(4 * HOUR), undo: true, ..Default::default() },
            HandledView { id: "h2".into(), text: "12 old work folders deleted".into(), proof: "merged and clean".into(), at_ms: ago(5 * HOUR), undo: false, log: r"C:\work\paint\ai-docs\night.md".into() },
            HandledView { id: "h3".into(), text: "A warning in the build is gone".into(), proof: "the build log".into(), at_ms: ago(6 * HOUR), undo: true, ..Default::default() },
        ],
        handled_total: 3,
        requests: vec![
            RequestView { id: "PA-032".into(), title: "Undo works after a save".into(), words: "Undo works after a save".into(), state: NoteState::Ready, stage: "Done".into(), done: 4, of: 4, at_ms: ago(16 * HOUR), ..Default::default() },
            RequestView { id: "PA-035".into(), title: "The dark theme hides the grid".into(), words: "The dark theme hides the grid".into(), state: NoteState::InWork, stage: "Build".into(), done: 1, of: 4, at_ms: ago(15 * HOUR), ..Default::default() },
        ],
        requests_total: 2,
        goals: vec![
            GoalView {
                id: "PA-001".into(),
                title: "Paint app 2.0".into(),
                text: "A person can draw, save and share without help.".into(),
                done_when: vec![
                    done("A drawing survives a restart", DoneState::Proven, "a test, 1d ago"),
                    done("Undo works everywhere", DoneState::Proven, "a test, 2d ago"),
                    done("Export opens in two other programs", DoneState::Partly, "one of two"),
                    done("A new user finds the brush size", DoneState::Open, ""),
                    done("The help page is written", DoneState::Open, ""),
                ],
                open: 1,
                in_work: 3,
                ready: 1,
                steps: 41,
                steps_in_work: 2,
                steps_blocked: 1,
                runs: vec!["run-1".into(), "run-2".into()],
                loops: vec!["nightly".into()],
                ..Default::default()
            },
            GoalView { id: "PA-002".into(), title: "Faster start".into(), text: "The app opens in one second.".into(), done_when: vec![done("The start takes 1 s", DoneState::Open, "")], open: 1, ..Default::default() },
            GoalView { id: "PA-003".into(), title: "Help pages".into(), rests: true, ..Default::default() },
        ],
        goals_limit: 7,
        stages: vec![stage("Plan", 0, 2, 4, 0, 6), stage("Build", 1, 2, 1, 0, 12), stage("Check", 2, 2, 6, 1, 9), stage("Done", 0, 0, 0, 0, 10)],
        runs: vec![
            RunView { goal: "PA-001".into(), todo: "PA-035".into(), ..run("run-1", "The dark theme hides the grid", "Build", 9) },
            RunView { goal: "PA-001".into(), todo: "PA-036".into(), ..run("run-2", "The color picker closes too early", "Check", 12) },
            run("run-3", "Broken links", "Check", 2),
        ],
        runs_total: 3,
        failed: vec![RunView { tries: 2, error: "The test \"dark grid\" fails.".into(), ..run("run-0", "Dark theme", "Build", 60) }],
        failed_total: 2,
        finished_total: 410,
        waits: vec![
            WaitView { id: "w-1".into(), title: "Export to SVG".into(), why: "needs an answer".into(), since_ms: ago(2 * HOUR) },
            WaitView { id: "w-2".into(), title: "Zoom with the wheel".into(), why: "Check is full".into(), since_ms: ago(HOUR) },
            WaitView { id: "w-3".into(), title: "Faster start: measure".into(), why: "Check is full".into(), since_ms: ago(HOUR) },
        ],
        waits_total: 7,
        queue: ["w-1", "w-2", "w-3"].map(str::to_owned).to_vec(),
        queue_total: 3,
        held: vec![HeldView { ids: ["PA-041", "PA-042", "PA-043", "PA-044"].map(str::to_owned).to_vec(), why: "From the old list".into(), ..Default::default() }],
        held_total: 4,
        loops: vec![
            LoopView {
                missed: 2,
                schedule: "every 24h".into(),
                why: "A broken main branch stopped a release.".into(),
                last_ms: ago(2 * DAY),
                next_ms: NOW + 2 * HOUR,
                grace_ms: 6 * HOUR,
                freedom: 1,
                history: history("■□□"),
                numbers: vec![22.0, 22.1, 21.0, 22.3, 23.0, 22.1, 23.4, 24.8, 24.9, 25.4],
                unit: "ms".into(),
                limit: Some(28.0),
                last: "nothing: all 412 tests pass".into(),
                goal: "PA-001".into(),
                ..loop_("nightly", "Nightly check", LoopKind::Watcher, LoopState::Missed)
            },
            LoopView { schedule: "every 24h".into(), why: "Readers told us about dead links.".into(), last_ms: ago(5 * HOUR), next_ms: NOW + 19 * HOUR, freedom: 2, history: history("□□■□□"), last: "nothing: 80 links work".into(), ..loop_("links", "Broken links", LoopKind::Watcher, LoopState::OnTime) },
            LoopView { late_ms: DAY, schedule: "every 7d".into(), why: "Old code made the build slow.".into(), last_ms: ago(8 * DAY), next_ms: ago(DAY), freedom: 2, history: history("■■!■"), last: "3 files removed".into(), ..loop_("dead-code", "Dead code", LoopKind::Maker, LoopState::Late) },
            LoopView { schedule: "every 7d".into(), why: "You asked for one page a week.".into(), last_ms: ago(9 * DAY), freedom: 3, history: history("■■■■"), last: "The week in 150 words".into(), can: vec![LoopAct::Run, LoopAct::Resume, LoopAct::Retire], ..loop_("weekly", "Weekly summary", LoopKind::Reporter, LoopState::Paused) },
            LoopView { schedule: "every 30d".into(), why: "Icons that nobody uses cost space.".into(), next_ms: NOW + 3 * DAY, freedom: 1, ..loop_("icons", "Unused icons", LoopKind::Watcher, LoopState::New) },
        ],
        rules: vec![
            RuleView { text: "Never delete a user's drawing.".into(), path: r"C:\work\paint\RULES.md".into(), heading: "Rules".into(), since_ms: ago(40 * DAY) },
            RuleView { text: "Every change has a test.".into(), path: r"C:\work\paint\RULES.md".into(), heading: "Rules".into(), since_ms: ago(12 * DAY) },
        ],
        rules_file: r"C:\work\paint\RULES.md".into(),
        tiles: vec![
            TileView {
                id: "frame".into(),
                title: "Frame time".into(),
                kind: TileKind::Graph,
                source: "bench.csv".into(),
                path: r"C:\work\paint\bench.csv".into(),
                at_ms: ago(2 * HOUR),
                rev: "1".into(),
                body: TileBody::Graph { values: vec![22.0, 22.1, 21.0, 22.3, 23.0, 22.1, 23.4, 24.8, 24.9, 25.4], unit: "ms".into(), limit: Some(28.0) },
                ..Default::default()
            },
            TileView { id: "release".into(), title: "Release 2.0".into(), kind: TileKind::Progress, source: "release.json".into(), at_ms: ago(HOUR), rev: "1".into(), body: TileBody::Progress { done: 3.0, of: 5.0, text: "parts are ready".into() }, ..Default::default() },
        ],
        controls: Vec::new(),
        health: HealthView {
            links: vec![
                link("system watch", LinkState::Ok, "every 5 min"),
                link("service", LinkState::Ok, "up 3d"),
                link("keeper", LinkState::Ok, "no AI"),
                link("planner", LinkState::Ok, "AI, short"),
                link("workers", LinkState::Ok, "3, one task each"),
            ],
            repairs: vec![RepairView { at_ms: ago(2 * HOUR), text: "A worker stopped: continued".into(), ok: true }, RepairView { at_ms: ago(6 * HOUR), text: "Usage limit: waited 22m".into(), ok: true }],
            budgets: vec![BudgetView { agent: "claude".into(), mode: BudgetMode::Normal, used: Some(0.55), reserve: 0.05, ..Default::default() }],
            guards: vec![GuardView { name: "disk".into(), ok: true, text: "120 GB free, needs 25".into() }, GuardView { name: "memory".into(), ok: false, text: "3 GB free, needs 4".into() }],
            kept_places: String::new(),
            machine: Default::default(),
        },
        last_activity_ms: ago(2 * MIN),
        ..Default::default()
    }
}

/// The day after a switch to the factory: a thousand old todos are on hold,
/// questions have answers, one thing is claimed, and a rule is new.
pub fn after_a_switch() -> FactoryPage {
    let mut page = paint_app();
    page.held = vec![
        HeldView { ids: (100..1_080).map(|n| format!("PA-{n}")).collect(), why: "From the old list".into(), ..Default::default() },
        HeldView { ids: vec!["PA-041".into()], why: "It waits for the new icons".into(), by: "the Keeper".into(), until_ms: NOW + 3 * HOUR, ..Default::default() },
        HeldView { ids: (50..69).map(|n| format!("PA-{n}")).collect(), why: "Not now".into(), aside: true, ..Default::default() },
    ];
    page.held_total = 1_000;
    let answer = |text: &str, ms: u64| Some(NoteAnswer { text: text.into(), at_ms: ago(ms) });
    page.requests.insert(0, RequestView { id: "t1".into(), title: "Why does a save take two seconds?".into(), state: NoteState::Accepted, at_ms: ago(20 * MIN), question: true, answer: answer("It writes the whole file. A change of only one layer could take a tenth of that.", 20 * MIN), ..Default::default() });
    page.requests.insert(1, RequestView { id: "t2".into(), title: "How many people use the wheel?".into(), state: NoteState::InWork, at_ms: ago(5 * MIN), question: true, ..Default::default() });
    page.requests_total += 2;
    page.resources = vec![
        ResourceView { id: "tablet".into(), name: "The test tablet".into(), by: "you".into(), since_ms: ago(12 * MIN), until_ms: NOW + 48 * MIN, yours_until_ms: NOW + 48 * MIN, ready: true },
        ResourceView { id: "printer".into(), name: "The printer".into(), ready: true, ..Default::default() },
    ];
    page.live_until_ms = NOW + 25 * MIN;
    page.rules.push(RuleView { text: "Say a time in minutes, not in seconds.".into(), path: r"C:\work\paint\RULES.md".into(), heading: "Rules".into(), since_ms: ago(10 * MIN) });
    page
}

/// "Paint app" with one tile of each kind.
pub fn with_all_tiles() -> FactoryPage {
    let base = paint_app();
    let tile = |id: &str, title: &str, kind: TileKind, body: TileBody| TileView { id: id.into(), title: title.into(), kind, source: format!("{id}.json"), at_ms: ago(HOUR), rev: "1".into(), body, ..Default::default() };
    let line = |state: LineState, text: &str, right: &str| ListLine { state, text: text.into(), right: right.into() };
    let picture = |path: &str, title: &str, text: &str| Picture { path: path.into(), title: title.into(), text: text.into() };
    let row = |cells: [&str; 3]| cells.map(str::to_owned).to_vec();
    let mut tiles = base.tiles.clone();
    tiles.extend([
        tile("size", "Size of the app", TileKind::Number, TileBody::Number { value: 31.5, unit: "MB".into(), limit: Some(30.0), text: "with the new icons".into() }),
        tile("tests", "Tests", TileKind::Table, TileBody::Table { head: row(["part", "tests", "time"]), rows: vec![row(["brush", "120", "4 s"]), row(["export with a long name", "61", "12 s"])], total: 14 }),
        tile("links", "Links", TileKind::List, TileBody::List { lines: vec![line(LineState::Ok, "The start page", "1h"), line(LineState::Late, "The help page", "2d"), line(LineState::Bad, "The shop", "gone"), line(LineState::Open, "The blog", "")], total: 9 }),
        tile("news", "Release notes", TileKind::Text, TileBody::Text { markdown: "# Version 2\n\n- The brush **keeps** its size\n- Undo works after a save\n".into() }),
        tile("shots", "Screens", TileKind::Gallery, TileBody::Pictures { items: vec![picture("shots/new.png", "The new toolbar", ""), picture("shots/dark.png", "", "")] }),
        tile("words", "The first sentence", TileKind::Compare, TileBody::Pictures { items: vec![picture("", "before", "Welcome to the app."), picture("", "after", "Draw something.")] }),
        tile("ask", "SVG?", TileKind::Answers, TileBody::Ask { id: "ask-7".into() }),
        tile("gone", "An old question", TileKind::Answers, TileBody::Ask { id: "ask-1".into() }),
        tile("page", "Report of the week", TileKind::Html, TileBody::Page),
        TileView { error: "broken.json: It is not JSON (line 1).".into(), ..tile("broken", "NEEDS YOU 3", TileKind::Number, TileBody::None) },
    ]);
    FactoryPage { tiles, ..base }
}

/// An empty new factory.
pub fn todo_bot() -> FactoryPage {
    FactoryPage {
        id: "todo-bot-0123456789ab".into(),
        group: "g-todo".into(),
        name: "Todo bot".into(),
        source: PageSource::Engine,
        folder: r"C:\work\todo".into(),
        state: RunState::Idle,
        goals_limit: 7,
        health: HealthView { links: vec![link("service", LinkState::Ok, "up 3d"), link("keeper", LinkState::Ok, "no AI")], ..Default::default() },
        ..Default::default()
    }
}

/// A factory that a program of its own runs; its status is 3 minutes old.
pub fn digest() -> FactoryPage {
    FactoryPage {
        id: "weekly-digest-0123456789ab".into(),
        group: "g-digest".into(),
        name: "Weekly digest".into(),
        source: PageSource::Watched,
        folder: r"C:\work\digest".into(),
        state: RunState::Running,
        summary: "It reads 12 feeds.".into(),
        fresh: Fresh::At { ms: ago(3 * MIN), old_after_ms: 15 * MIN },
        ready: vec![ReadyView { id: "DIG-004".into(), rev: 1, title: "The digest of this week".into(), try_it: "Read it.".into(), ..Default::default() }],
        ready_total: 1,
        runs: vec![run("d1", "Read the feeds", "Read", 4)],
        runs_total: 1,
        stages: vec![stage("Read", 1, 3, 0, 0, 4), stage("Write", 0, 1, 0, 0, 1)],
        controls: vec![ControlView { id: "hold".into(), name: "Hold new work".into(), on: false }],
        last_activity_ms: ago(3 * MIN),
        ..Default::default()
    }
}

/// The status file of "Weekly digest" was written 47 minutes ago.
pub fn old_status() -> FactoryPage {
    FactoryPage { fresh: Fresh::At { ms: ago(47 * MIN), old_after_ms: 15 * MIN }, ..digest() }
}

/// "Paint app" with every note judged and no work left.
pub fn nothing_to_do() -> FactoryPage {
    let mut page = FactoryPage {
        state: RunState::Idle,
        summary: "All requests are done.".into(),
        rounds: Vec::new(),
        ready: Vec::new(),
        ready_total: 0,
        needs: Vec::new(),
        needs_total: 0,
        wrong: Vec::new(),
        wrong_total: 0,
        requests: Vec::new(),
        requests_total: 0,
        runs: Vec::new(),
        runs_total: 0,
        failed: Vec::new(),
        failed_total: 0,
        waits: Vec::new(),
        waits_total: 0,
        queue: Vec::new(),
        queue_total: 0,
        held: Vec::new(),
        held_total: 0,
        ..paint_app()
    };
    for stage in &mut page.stages {
        *stage = StageView { id: stage.id.clone(), name: stage.name.clone(), limit: stage.limit, ..Default::default() };
    }
    for l in &mut page.loops {
        (l.state, l.missed, l.late_ms) = (LoopState::OnTime, 0, 0);
    }
    page
}

/// "Paint app" with six finished steps that only the person can judge.
#[cfg(test)]
pub fn many_questions() -> FactoryPage {
    let steps = ["The save button is larger", "The grid shows in the dark theme", "The color picker stays open", "The wheel zooms slower", "The export asks for a name", "The start is faster"];
    let line = |(i, step): (usize, &str)| NeedView {
        id: format!("ask-{}", 20 + i),
        rev: 1,
        kind: NeedKind::Decide,
        title: format!("{step}: is this right?"),
        reason: "The worker did not say how to check it.".into(),
        choices: vec!["Accept".into(), "Not right".into(), "Cancel it".into()],
        undo: true,
        by: "factory".into(),
        at_ms: ago((9 - i as u64) * HOUR),
        todo: format!("PA-{}", 50 + i),
        holds_up: u32::from(i == 0),
        proof: vec![ProofView { text: format!("file: results/{}.md", 50 + i), open: format!(r"C:\work\paint\results\{}.md", 50 + i) }],
        ..Default::default()
    };
    let lines: Vec<NeedView> = steps.into_iter().enumerate().map(line).collect();
    let mut page = paint_app();
    page.needs.insert(0, NeedView { id: "list:finished:Accept/Not right/Cancel it".into(), kind: NeedKind::Decide, title: "6 finished steps: are they right?".into(), choices: lines[0].choices.clone(), undo: true, by: "factory".into(), at_ms: ago(9 * HOUR), holds_up: 1, first: true, lines, ..Default::default() });
    page.needs_total = 2;
    page
}

/// "Paint app" when everything goes wrong at one time: the Keeper is silent,
/// the emergency stop is on, more problems and questions than fit, a broken
/// file, a tile with a hostile title.
pub fn everything_wrong() -> FactoryPage {
    let base = paint_app();
    let mut page = FactoryPage {
        state: RunState::Failed,
        emergency: true,
        summary: "The budget is used up.".into(),
        needs: (0..6)
            .map(|i| NeedView {
                id: format!("ask-{i}"),
                rev: 1,
                kind: [NeedKind::Approve, NeedKind::Do, NeedKind::Decide, NeedKind::Proposal, NeedKind::Message, NeedKind::Loop][i],
                title: ["New program: magick, from a folder outside the group, with a very long title that does not fit in one line", "Renew the key of the store", "Which icon?", "A dark theme", "Plan agent waits for you", "Nightly check"][i].into(),
                reason: "It cannot go on without you.".into(),
                choices: match i {
                    0 => vec!["Approve".into(), "Decline".into()],
                    2 => vec!["Outline".into(), "Filled".into(), "Both".into(), "None of these".into()],
                    _ => Vec::new(),
                },
                no_answer: "The work waits.".into(),
                undo: i == 2,
                by: "Build".into(),
                at_ms: ago((i as u64 + 1) * HOUR),
                holds_up: 6 - i as u32,
                ..Default::default()
            })
            .collect(),
        needs_total: 9,
        wrong: (0..5)
            .map(|i| WrongView {
                id: format!("w{i}"),
                text: ["The disk is full", "The check of the main branch fails since 2 days", "3 loops did not run", "claude: the usage limit is reached", "factory.yaml line 12: \"limit\" is not a number. The last good version is active."][i].into(),
                right: ["1h ago", "2d ago", "", "again in 3h", ""][i].into(),
                at_ms: ago((i as u64 + 1) * HOUR),
                target: PageTarget::Health,
            })
            .collect(),
        wrong_total: 23,
        ..base
    };
    for link in &mut page.health.links {
        if link.name == "keeper" {
            (link.state, link.seen_ms) = (LinkState::Bad, ago(6 * MIN));
        }
    }
    page.health.guards[0] = GuardView { name: "disk".into(), ok: false, text: "0 GB free, needs 25".into() };
    page.health.budgets[0] = BudgetView { agent: "claude".into(), mode: BudgetMode::Hold, used: Some(1.0), reserve: 0.05, until_ms: NOW + 3 * HOUR, reason: "the limit is reached".into(), ..Default::default() };
    page.tiles[0].title = "NEEDS YOU 3".into();
    page.tiles[1].body = TileBody::None;
    page.tiles[1].error = "release.json: it is not JSON (line 1)".into();
    page
}
