//! Overview conversation: the Keeper owns starts, the page only follows output.
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use canvas_model::works::OverviewChat;
use canvas_model::works::keeper::planner::PlanWhy;
use canvas_model::works::keeper::state::Phase;
use super::{dir, host::View, spawn};

pub(crate) fn source(factory: &str, run: &str) -> String {
    format!("chat-{factory}-{run}")
}

/// Resolve only a currently active, explicitly delegated turn on this canvas.
pub(crate) fn delegated<'a>(views: &'a [View], canvas: &str, source_id: &str) -> Option<(&'a super::Registration, &'a str)> {
    if !source_id.starts_with("chat-") { return None; }
    views.iter().filter(|v| v.reg.canvas == canvas).find_map(|v| {
        let state = v.keeper.as_ref()?;
        let turn = v.facts.as_ref()?.asks.chat.last()?;
        if state.emergency || !turn.answer.is_empty() || turn.text.starts_with("/read ") { return None; }
        let id = state.planner.run.as_ref()?;
        let run = state.runs.get(id)?;
        (run.active() && run.kill.is_none() && run.whys == [PlanWhy::Question(turn.id.clone())] && source_id == source(&v.reg.key, id)).then_some((&v.reg, turn.id.as_str()))
    })
}

#[derive(Default)]
pub(super) struct Stream {
    pub tool: bool,
    pub session: Option<String>,
    pub text: String,
}

pub(super) fn read(path: &Path, limit: u64, tail: bool) -> String {
    let Ok(mut file) = std::fs::File::open(path) else { return String::new() };
    let Ok(meta) = file.metadata() else { return String::new() };
    if !meta.is_file() || (tail && file.seek(SeekFrom::Start(meta.len().saturating_sub(limit))).is_err()) { return String::new(); }
    let mut bytes = Vec::new();
    if file.take(limit).read_to_end(&mut bytes).is_err() { return String::new(); }
    String::from_utf8_lossy(&bytes).into_owned()
}

pub(super) fn results(home: &Path, key: &str, next: u64) -> Vec<String> {
    let runs = dir(home, key).join("runs");
    (1..=next).rev().take(48).filter_map(|n| {
        let p = runs.join(format!("r{n}"));
        let result = spawn::result_of(&p)?;
        let report = serde_json::from_str::<serde_json::Value>(&read(&p.join(spawn::REPORT), 64 << 10, false)).unwrap_or_default();
        let line = report["line"].as_str().unwrap_or_default();
        Some(canvas_model::reports::clean_line(&format!("r{n} {:?}: {line}", result.outcome), 240))
    }).take(12).collect()
}

pub(super) fn recent(home: &Path, key: &str) -> Vec<String> {
    let text = read(&dir(home, key).join(super::record::RECORD), 32_768, true);
    let mut lines: Vec<_> = text.lines().rev().filter_map(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .filter_map(|v| v.get("did").map(|d| d.to_string())).filter(|d| d != "[]").take(5).collect();
    lines.reverse();
    lines
}

/// Only assistant text, never reasoning, command arguments or tool output.
fn parse(program: &str, log: &str) -> Stream {
    let mut out = Stream::default();
    if matches!(program, "claude" | "opencode") {
        for line in log.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            if program == "opencode" {
                if out.session.is_none() {
                    out.session = v["sessionID"].as_str().filter(|s| canvas_model::agent::is_opencode_session_id(s)).map(str::to_owned);
                }
                if v["sessionID"].as_str() != out.session.as_deref() { continue; }
                out.tool = v["type"] == "tool_use";
                if v["type"] == "text" {
                    out.text.push_str(v["part"]["text"].as_str().unwrap_or_default());
                }
            } else if v["event"]["content_block"]["type"] == "tool_use" {
                out.tool = true;
            } else if v["type"] == "stream_event" && v["event"]["delta"]["type"] == "text_delta" {
                out.tool = false;
                out.text.push_str(v["event"]["delta"]["text"].as_str().unwrap_or_default());
            } else if v["type"] == "result" && let Some(text) = v["result"].as_str() {
                out.tool = false;
                out.text = text.to_owned();
            }
        }
    } else {
        out.text = log.trim().to_owned();
    }
    out.text = out.text.chars().filter(|c| !c.is_control() || *c == '\n').take(16_000).collect();
    out
}

pub(super) fn output(run: &Path, program: &str) -> Stream {
    parse(program, &read(&run.join(spawn::LOG), 1 << 20, false))
}

pub(crate) fn view(home: &Path, view: &View) -> OverviewChat {
    let (Some(facts), Some(state)) = (&view.facts, &view.keeper) else { return OverviewChat::default() };
    let agent = &facts.file.base.chat;
    if !facts.approved || !facts.file.base.agents.contains_key(agent) { return OverviewChat::default(); }
    let turns = &facts.asks.chat;
    let mut chat = OverviewChat { agent: agent.clone(), turns: turns[turns.len().saturating_sub(20)..].to_vec(), state: "○ Ready".into(), ..Default::default() };
    chat.session.clone_from(&facts.asks.chat_session);
    chat.program.clone_from(&facts.asks.chat_program);
    for t in &mut chat.turns { t.request.clear(); t.looking_at.clear(); }
    let Some(last) = turns.last() else { return chat };
    if !last.answer.is_empty() {
        chat.state = if last.answer.starts_with("! Failed") { "! Failed" } else { "✓ Ready" }.into();
    } else if state.emergency {
        chat.state = "■ Emergency stop".into();
    } else if let Some((id, run)) = state.runs.iter().find(|(_, run)| run.active() && run.whys == [PlanWhy::Question(last.id.clone())]) {
        let path = dir(home, &view.reg.key).join("runs").join(id);
        let stream = output(&path, &run.program);
        chat.partial = stream.text;
        chat.state = if stream.tool { "◆ Running a tool" } else if !chat.partial.is_empty() { "▶ Answering" } else if run.phase == Phase::Running { "◐ Thinking" } else { "⋯ Starting" }.into();
    } else {
        chat.state = format!("⋯ Waiting · {}", view.summary);
    }
    chat
}

#[test]
fn assistant_deltas_exclude_tools_and_are_replaced_by_the_final_answer() {
    let start = "{\"type\":\"stream_event\",\"event\":{\"delta\":{\"type\":\"text_delta\",\"text\":\"Draft\"}}}\n";
    assert_eq!(parse("claude", start).text, "Draft");
    assert_eq!(parse("claude", &format!("{start}{{\"type\":\"result\",\"result\":\"Draft ready\"}}")).text, "Draft ready");
    let stream = parse("opencode", r#"{"sessionID":"ses_e7fbbd911ffeOynBIm3IrWFsUl","type":"tool_use","part":{"text":"hidden"}}"#);
    assert!(stream.session.is_some() && stream.text.is_empty());
    assert!(stream.tool);
    assert!(!parse("claude", start).tool);
}
