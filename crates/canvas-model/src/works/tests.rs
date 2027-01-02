//! Tests of the factory types: words and fields of other versions, the key,
//! asks, marks.

use serde::de::DeserializeOwned;

use super::*;

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(value: T) {
    let text = serde_json::to_string(&value).unwrap();
    assert_eq!(serde_json::from_str::<T>(&text).unwrap(), value, "{text}");
}

#[test]
fn unknown_words_load() {
    macro_rules! later {
        ($($name:ty),* $(,)?) => { $( assert_eq!(serde_json::from_str::<$name>("\"later\"").unwrap(), <$name>::Unknown, stringify!($name)); )* };
    }
    later!(DoneState, Lane, VerdictKind, TicketState, crate::todos::Level);
    later!(AskKind, Stake, NoteState, LoopKind, LoopState, LoopWord, LoopSource, LoopAct, BudgetMode, SourceState, ControlDoes, FindingLevel);
    later!(PageSource, RunState, NeedKind, TileKind, LineState, LinkState);
    assert_eq!(serde_json::from_str::<PageTarget>(r#"{"to":"later","id":"x"}"#).unwrap(), PageTarget::Unknown);
    assert_eq!(serde_json::from_str::<TileBody>(r#"{"is":"later","values":[1]}"#).unwrap(), TileBody::Unknown);
    assert_eq!(serde_json::from_str::<Msg>(r#"{"kind":"later","factories":[1]}"#).unwrap(), Msg::Unknown);
    // One new word (and a new field) in a page: everything beside it stays.
    let text = r#"{"id":"k","name":"Digest","state":"later","needs_total":3,"new_field":{"a":1},
        "loops":[{"id":"links","state":"later","freedom":2,"history":[{"at_ms":5,"word":"found","number":1.5}]}],
        "wrong":[{"id":"w","text":"Late","target":{"to":"later"}}]}"#;
    let page: FactoryPage = serde_json::from_str(text).unwrap();
    let expected = FactoryPage {
        id: "k".into(),
        name: "Digest".into(),
        state: RunState::Unknown,
        needs_total: 3,
        loops: vec![LoopView { id: "links".into(), state: LoopState::Unknown, freedom: 2, history: vec![LoopResult { at_ms: 5, word: LoopWord::Found, number: Some(1.5), ..Default::default() }], ..Default::default() }],
        wrong: vec![WrongView { id: "w".into(), text: "Late".into(), target: PageTarget::Unknown, ..Default::default() }],
        ..Default::default()
    };
    assert_eq!(page, expected);
}

#[test]
fn default_page_is_small() {
    let text = serde_json::to_string(&FactoryPage::default()).unwrap();
    assert!(text.len() < 120, "{text}");
    round_trip(FactoryPage::default());
}

#[test]
fn defaults_are_the_designs() {
    let file: FactoryFile = serde_json::from_str(r#"{"name":"Digest"}"#).unwrap();
    assert_eq!(file.limits, Limits { goals: 7, archive_days: 14, findings_share: 0.25, tries: 3 });
    assert_eq!(file.budget, BudgetSpec { reserve: 0.05, turbo_until: None });
    assert_eq!(file.brief, BriefSpec { at_minutes: 480, words: 150, send: vec![] });
    assert_eq!(SourceConfig::default().every_secs, 300);
    // A zero that somebody chose is not the default: it is written.
    round_trip(FactoryFile {
        limits: Limits { goals: 0, archive_days: 0, findings_share: 0.0, tries: 0 },
        budget: BudgetSpec { reserve: 0.0, turbo_until: None },
        brief: BriefSpec { at_minutes: 0, words: 0, send: vec![] },
        ..file
    });
    round_trip(SourceConfig { every_secs: 0, ..Default::default() });
    round_trip(LoopSpec { run: LoopRun::Agent { agent: "writer".into(), prompt: "prompts/links.md".into() }, ..Default::default() });
    round_trip(LoopSpec { run: LoopRun::Program(vec!["check".into(), "--all".into()]), ..Default::default() });
}

#[test]
fn keys_are_safe() {
    let long = "x".repeat(300);
    let groups = ["a/b", "..", "CON", "", long.as_str(), "Ä b", "a-b", "con"];
    let mut keys = Vec::new();
    for group in groups {
        let made = key("c1", group);
        assert!((1..=64).contains(&made.len()) && made.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'), "{group:?}: {made}");
        assert!(!["con", "nul", "aux", "prn"].contains(&made.as_str()) && !made.starts_with('-'), "{made}");
        assert_eq!(made, key("c1", group), "stable");
        assert_ne!(made, key("c2", group), "another canvas");
        keys.push(made);
    }
    let all = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), all, "all different: {keys:?}");
    // Folders are named by it: it must never change.
    assert_eq!(key("c1", "Weekly Digest"), "weekly-digest-a9e1bff25c0b");
}

#[test]
fn asks_are_checked() {
    let ask = NewAsk { kind: AskKind::Decide, title: "Which colour?".into(), reason: "Both work.".into(), choices: vec!["Blue".into(), "Grey".into()], recommended: Some(1), ..Default::default() };
    assert_eq!(ask.validate(), Ok(()));
    assert_eq!(NewAsk { title: "é".repeat(120), reason: "é".repeat(600), ..ask.clone() }.validate(), Ok(()), "characters, not bytes");
    assert_eq!(NewAsk { default_choice: Some(0), default_after_ms: 1_800_000, ..ask.clone() }.validate(), Ok(()));
    for bad in [
        NewAsk { kind: AskKind::Unknown, ..ask.clone() },
        NewAsk { choices: vec!["x".into(); 5], ..ask.clone() },
        NewAsk { recommended: Some(2), ..ask.clone() },
        NewAsk { choices: vec![], recommended: Some(0), ..ask.clone() },
        NewAsk { default_choice: Some(2), default_after_ms: 1, ..ask.clone() },
        NewAsk { default_choice: Some(0), ..ask.clone() },
        NewAsk { default_after_ms: 1, ..ask.clone() },
        NewAsk { stakes: vec![Stake::Unknown], default_choice: Some(0), default_after_ms: 1_800_000, ..ask.clone() },
        NewAsk { stakes: vec![Stake::Money; 9], ..ask.clone() },
        NewAsk { title: "  ".into(), ..ask.clone() },
        NewAsk { title: "x".repeat(121), ..ask.clone() },
        NewAsk { reason: "x".repeat(601), ..ask.clone() },
    ] {
        assert!(bad.validate().is_err(), "{bad:?}");
    }
    let stored = Ask { id: "a1".into(), rev: 2, new: ask, by: "Writer".into(), at_ms: 5, times: 3, answer: Some(AskAnswer { choice: Some(0), text: "Go".into(), by: "you".into(), at_ms: 6, taken: true }), withdrawn: true, back: vec![AskBack { text: "Why?".into(), at_ms: 7, answer: "It is warm.".into(), answered_ms: 8 }] };
    assert_eq!(serde_json::to_value(&stored).unwrap()["title"], "Which colour?", "one flat object");
    round_trip(stored);
}

#[test]
fn states_have_one_cell_glyphs() {
    use unicode_width::UnicodeWidthStr;
    let loops = [LoopState::New, LoopState::OnTime, LoopState::Late, LoopState::Missed, LoopState::Failed, LoopState::Paused, LoopState::Unknown].map(|s| (s.glyph(), s.word()));
    let sources = [
        SourceState::Off,
        SourceState::New,
        SourceState::Ok,
        SourceState::Checking,
        SourceState::Waiting,
        SourceState::SignIn,
        SourceState::NoAccess,
        SourceState::ReadOnly,
        SourceState::Failed,
        SourceState::Newer,
        SourceState::Unknown,
    ]
    .map(|s| (s.glyph(), s.word()));
    for states in [&loops[..], &sources[..]] {
        for (n, (glyph, word)) in states.iter().enumerate() {
            assert!(glyph.width() == 1 && !word.is_empty(), "{glyph} {word}");
            assert!(!states[..n].contains(&(*glyph, *word)), "{glyph} {word} twice");
        }
    }
}

#[test]
fn ops_round_trip() {
    let f = || "digest-1".to_owned();
    let t = |text: &str| text.to_owned();
    for act in [LoopAct::Run, LoopAct::Pause, LoopAct::Resume, LoopAct::Retire, LoopAct::Keep, LoopAct::Up, LoopAct::Down] {
        round_trip(Op::Loop { factory: f(), id: t("links"), act });
    }
    for kind in [TellKind::Live, TellKind::Task, TellKind::Question, TellKind::Rule] {
        round_trip(Op::Tell { factory: f(), kind, text: t("Hello") });
    }
    for act in [ControlAct::Pause, ControlAct::Resume, ControlAct::StopNow, ControlAct::Budget { agent: t("claude"), mode: BudgetMode::Turbo, until_ms: Some(9), until_reset: true, cap: Some(0.5) }, ControlAct::Named { id: t("night") }, ControlAct::EndLive, ControlAct::EndEmergency, ControlAct::Claim { resource: t("gpu"), until_ms: 9 }, ControlAct::Release { resource: t("gpu") }] {
        round_trip(Op::Control { factory: f(), act });
    }
    for act in [StandingAct::Grant { rev: 1, until_ms: 9, per_day: 20 }, StandingAct::End] {
        round_trip(Op::Standing { factory: f(), id: t("p1"), act });
    }
    for act in [QueueAct::Hold { why: t("later"), until_ms: Some(9) }, QueueAct::Release, QueueAct::Aside { why: t("later") }, QueueAct::First, QueueAct::Last, QueueAct::Exempt { on: true }] {
        round_trip(Op::QueueMany { factory: f(), todos: vec![t("DIG-001"), t("DIG-002")], act: act.clone() });
        round_trip(Op::Queue { factory: f(), todo: t("DIG-001"), act });
    }
    round_trip(Op::Example { group: "g1".into(), id: "todo-bot".into() });
    round_trip(Op::TakeOver { factory: f(), handover: serde_json::json!({ "format": 1 }) });
    for op in [
        Op::Answer { factory: f(), need: t("a1"), rev: 2, choice: 1, note: t("n") },
        Op::AnswerLines { factory: f(), list: t("list:finished"), lines: vec![crate::works::ops::LineAnswer { need: t("a1"), rev: 2, choice: 0, note: t("n") }] },
        Op::AskBack { factory: f(), need: t("a1"), text: t("Why?") },
        Op::Reopen { factory: f(), need: t("a1") },
        Op::RoundStart { factory: f(), title: t("Review 7"), build: t("b1") },
        Op::RoundNote { factory: f(), round: t("r1"), words: t("Too dark"), picture: t("p.png"), build: t("b1") },
        Op::RoundEnd { factory: f(), round: t("r1") },
        Op::Undo { factory: f(), handled: t("h1") },
        Op::LoopFeedback { factory: f(), id: t("links"), text: t("less") },
        Op::Feedback { factory: f(), post: Box::new(feedback::Submission::Start {
            item: feedback::Item { kind: feedback::Kind::Report, id: t("edition-1"), report_width: 80, ..Default::default() },
            passage: Some(feedback::Passage { start: 0, quote: t("Headline") }),
            note: feedback::Note { reaction: feedback::Reaction::Useful, ..Default::default() },
        }) },
        Op::FeedbackAnswer { factory: f(), id: t("feedback-1"), rev: 1, acted: false, text: t("Thanks") },
        Op::FeedbackRead { factory: f(), id: t("feedback-1"), rev: 1 },
        Op::PinTile { factory: f(), tile: t("t1"), on: true },
        Op::Connect { group: t("g1"), fingerprint: t("ff") },
        Op::Disconnect { factory: f() },
        Op::Approve { factory: f(), fingerprint: t("ff") },
        Op::ConnectTask { factory: f(), task: ConnectedTask { name: t("Backup"), why: t("Safety"), every_ms: Some(1), ..Default::default() } },
        Op::Offer { factory: f(), kind: t("spacing"), accept: true },
    ] {
        round_trip(op);
    }
    for op in [
        SourceOp::Connect { kind: t("github"), name: t("Bugs"), target: t("o/r"), board: t("DIG") },
        SourceOp::Remove { source: t("s1") },
        SourceOp::SetWriteBack { source: t("s1"), on: true },
        SourceOp::SetSort { source: t("s1"), on: false },
        SourceOp::CheckNow { source: t("s1") },
        SourceOp::Use { source: t("s1"), key: t("42"), words: t("seen") },
        SourceOp::TakeText { source: t("s1"), key: t("42"), words: t("ab12") },
        SourceOp::KeepText { source: t("s1"), key: t("42"), words: t("ab12") },
        SourceOp::ProposeComment { source: t("s1"), key: t("42") },
        SourceOp::SetOwners { source: t("s1"), seen: t("ab12"), owners: vec![crate::works::ChatOwner { account: t("42"), at_once: true, ..Default::default() }] },
        SourceOp::TestMessage { source: t("s1") },
    ] {
        round_trip(op);
    }
    let page = FactoryPage { id: f(), fresh: Fresh::At { ms: 1, old_after_ms: 2 }, tiles: vec![TileView { body: TileBody::Number { value: 2.5, unit: t("ms"), limit: Some(3.0), text: String::new() }, ..Default::default() }], ..Default::default() };
    round_trip(Msg::Page(WorksPage { sent_ms: 5, more: 3, factories: vec![page], unconnected: vec![Unconnected { group: t("g2"), ..Default::default() }], canvas: t("c1"), look_only: true }));
    // How the service's outbox tells a page (the newest is enough) from an answer.
    assert!(serde_json::to_string(&Msg::Page(WorksPage::default())).unwrap().starts_with(canvas_common::protocol::WORKS_PAGE));
    assert!(!serde_json::to_string(&Msg::Answer { request: t("q1"), ok: true, message: String::new() }).unwrap().starts_with(canvas_common::protocol::WORKS_PAGE));
    round_trip(Msg::Answer { request: t("q1"), ok: false, message: t("No") });
    // The words on the wire.
    let text = serde_json::to_string(&Op::Control { factory: f(), act: ControlAct::StopNow }).unwrap();
    assert_eq!(text, r#"{"op":"control","factory":"digest-1","act":{"do":"stop_now"}}"#);
}

#[test]
fn numbers_that_are_not_finite_never_break_a_page_or_a_record() {
    let bad = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
    for n in bad {
        let tile = |body| TileView { body, ..Default::default() };
        let page = FactoryPage {
            id: "k".into(),
            loops: vec![LoopView { numbers: vec![1.0, n, 2.0], limit: Some(n), history: vec![LoopResult { at_ms: 1, number: Some(n), ..Default::default() }], ..Default::default() }],
            tiles: vec![
                tile(TileBody::Number { value: n, unit: "ms".into(), limit: Some(n), text: String::new() }),
                tile(TileBody::Graph { values: vec![n, 3.0], unit: String::new(), limit: Some(n) }),
                tile(TileBody::Progress { done: n, of: 4.0, text: String::new() }),
            ],
            health: HealthView { budgets: vec![BudgetView { used: Some(n as f32), reserve: n as f32, ..Default::default() }], ..Default::default() },
            ..Default::default()
        };
        let text = serde_json::to_string(&Msg::Page(WorksPage { factories: vec![page], ..Default::default() })).unwrap();
        let Msg::Page(read) = serde_json::from_str(&text).unwrap() else { panic!("{text}") };
        let read = &read.factories[0];
        assert_eq!((&read.loops[0].numbers, read.loops[0].limit, read.loops[0].history[0].number), (&vec![1.0, 2.0], None, None));
        assert!(matches!(&read.tiles[0].body, TileBody::Number { value, limit: None, unit, .. } if value.is_nan() && unit == "ms"), "not known, and not 0");
        assert!(matches!(&read.tiles[1].body, TileBody::Graph { values, limit: None, .. } if values == &[3.0]));
        assert!(matches!(&read.tiles[2].body, TileBody::Progress { done, of, .. } if done.is_nan() && *of == 4.0));
        assert_eq!((read.health.budgets[0].used, read.health.budgets[0].reserve), (None, 0.0));
        let record = LoopRecord { numbers: vec![(1, n), (2, 5.0)], paused: true, ..Default::default() };
        let read: LoopRecord = serde_json::from_str(&serde_json::to_string(&record).unwrap()).unwrap();
        assert_eq!((read.numbers, read.paused), (vec![(2, 5.0)], true));
    }
    // Written by something else, with the nulls in it.
    let read: LoopRecord = serde_json::from_str(r#"{"numbers":[[1,null],[2,5.0]],"paused":true}"#).unwrap();
    assert_eq!((read.numbers, read.paused), (vec![(2, 5.0)], true));
    let read: TileBody = serde_json::from_str(r#"{"is":"graph","values":[null,3]}"#).unwrap();
    assert_eq!(read, TileBody::Graph { values: vec![3.0], unit: String::new(), limit: None });
}

#[test]
fn a_newer_freshness_or_start_is_unknown_and_what_is_beside_it_stays() {
    for fresh in [r#"{"from":"later"}"#, r#"{"from":"later","ms":5}"#] {
        let page: FactoryPage = serde_json::from_str(&format!(r#"{{"id":"k","fresh":{fresh}}}"#)).unwrap();
        assert_eq!((page.id.as_str(), page.fresh), ("k", Fresh::Unknown), "never live");
    }
    for run in [r#""later""#, r#"{"later":{"x":1}}"#, r#"{"later":[1]}"#, r#"{"agent":{"agent":"a"}}"#] {
        assert_eq!(serde_json::from_str::<LoopRun>(run).unwrap(), LoopRun::Unknown, "{run}");
    }
    for run in [LoopRun::Agent { agent: "a".into(), prompt: "p.md".into() }, LoopRun::Program(vec!["check".into(), "--all".into()]), LoopRun::Unknown] {
        assert_eq!(serde_json::from_str::<LoopRun>(&serde_json::to_string(&run).unwrap()).unwrap(), run);
    }
}
