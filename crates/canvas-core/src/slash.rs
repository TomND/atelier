//! The "/" skill hint (both front ends): `/` at the start of a word in an
//! agent session's terminal lists the skills that session gets
//! (`canvas_model::skills::for_session` over the ✦ Skills view's listing),
//! narrowed by name as you type. Only a hint: every key still reaches the
//! agent, so its own `/` menu keeps working; a click on a row types the rest
//! of the name as the agent calls it (Claude Code: `plugin:name` for a
//! plugin's skill), never Enter. The client follows what it typed on each
//! terminal's input line since the last Enter or Ctrl+C (keys it cannot
//! follow make the line unknown). Drawn at the terminal's top-right corner,
//! or its bottom-right one when the input line is near the top (a short
//! conversation), decided as it opens: the agents hide the terminal's cursor
//! and draw their own `/` menus under the prompt (Copilot, Claude Code) or
//! over it (OpenCode), so the hint keeps to the side away from the input.

use std::collections::HashMap;
use std::time::Duration;

use canvas_model::skills::{self as sk, SessionScope, SessionSkill, SkillSource, SourceKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::agents::AgentKind;
use crate::app::App;
use crate::dialogs::Hit;
use crate::doc::NodeKind;
use crate::paint::{ATTENTION, MODAL, MUTED, PURPLE, ROUND, TEXT, bold, fg, fill, outline, put, text_width, truncate};
use crate::protocol::{ClientMsg, Input, Key, MOD_ALT, MOD_CTRL};

/// Skill rows the hint shows at most.
pub const MAX_ROWS: usize = 8;
/// A listing older than this is asked again when the hint opens.
const STALE: Duration = Duration::from_secs(120);
/// A listing without the session's folder is asked again when it is older than this.
const UNLISTED: Duration = Duration::from_secs(10);
/// Text on an input line the client cannot follow (history, cursor moves, pastes).
const UNKNOWN: char = '\u{1}';
/// Bytes of a line kept (its end matters).
const MAX_LINE: usize = 256;
/// Terminals narrower or lower than this get no hint.
const MIN_WIDTH: u16 = 24;
const MIN_HEIGHT: u16 = 5;
/// The hint's widest, and its description column's.
const MAX_WIDTH: u16 = 64;
const MAX_DESCRIPTION: usize = 36;
/// Rows an agent's input takes above the row found for it (an input box's
/// border and line, a status line under it), kept clear of the hint.
const INPUT_ROWS: u16 = 4;

/// The hint's state.
#[derive(Default)]
pub struct SlashState {
    /// What was typed on each terminal's input line since its last Enter, as
    /// far as this client can follow (none: an empty line).
    lines: HashMap<String, String>,
    /// The open hint.
    pub open: Option<Hint>,
}

/// An open hint: its terminal and the name typed after `/`.
#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    pub term: String,
    pub query: String,
    /// At the terminal's bottom-right corner (else its top-right one): its
    /// input line was too high when the hint opened (a short conversation).
    pub below: bool,
}

/// What the hint shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// The first listing is on its way.
    Loading,
    /// The listing failed (an older service): why.
    Failed(String),
    /// The matching skills, best first.
    Skills(Vec<SessionSkill>),
}

/// A character of a skill's name.
fn name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')
}

/// How well `name` matches `query` (lowercase): 0 it starts with it, 1 a
/// word of it does, 2 it contains it.
fn tier(name: &str, query: &str) -> Option<u8> {
    let name = name.to_lowercase();
    if name.starts_with(query) {
        Some(0)
    } else if name.split(['-', '_', ':', '.']).any(|word| word.starts_with(query)) {
        Some(1)
    } else {
        name.contains(query).then_some(2)
    }
}

/// The skills whose name (or what their agent calls them) has `query`, best
/// first: names starting with it, then names with a word starting with it,
/// then the others containing it; alphabetical within each (case does not matter).
pub fn rank(skills: Vec<SessionSkill>, query: &str) -> Vec<SessionSkill> {
    let query = query.to_lowercase();
    let mut ranked: Vec<(u8, String, SessionSkill)> = skills
        .into_iter()
        .filter_map(|skill| {
            let best = tier(&skill.skill.name, &query).into_iter().chain(tier(&skill.call, &query)).min()?;
            Some((best, skill.call.to_lowercase(), skill))
        })
        .collect();
    ranked.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    ranked.into_iter().map(|(_, _, skill)| skill).collect()
}

/// Who a terminal's session is, for its skills.
struct Scope {
    agent: AgentKind,
    cwd: String,
    group: Option<String>,
    /// A canvas-wide agent's slug and given library skills.
    canvas_agent: Option<(String, Vec<String>)>,
}

impl App {
    pub(crate) fn has_terminal_draft(&self, id: &str) -> bool {
        self.slash.lines.get(id).is_some_and(|line| !line.is_empty())
    }

    /// An agent session's terminal (not a shell box, not the demo).
    fn slash_scope(&self, id: &str) -> Option<Scope> {
        let node = self.doc.node(id).filter(|n| n.kind == NodeKind::Session && n.command.is_none() && !self.demo)?;
        let cwd = node.cwd.clone().filter(|c| !c.trim().is_empty()).or_else(|| self.summary(node).map(|s| s.cwd.clone())).unwrap_or_default();
        let passive = node.passive.as_ref();
        let canvas_agent = node.is_canvas_agent().then(|| passive.map(|p| (p.slug.clone(), p.skills.clone())).unwrap_or_default());
        // A group's passive session gets its group's folders wherever its box is.
        let group = passive.map(|p| p.group.clone()).filter(|g| !g.is_empty()).or_else(|| self.group_for_session(id).map(|g| g.id));
        Some(Scope { agent: crate::agents::agent_of(node), cwd, group, canvas_agent })
    }

    /// The skills terminal `id`'s session gets (`None`: not an agent session).
    pub fn session_skills(&self, id: &str) -> Option<Vec<SessionSkill>> {
        let scope = self.slash_scope(id)?;
        let canvas_agent = scope.canvas_agent.as_ref().map(|(slug, given)| (slug.as_str(), given.as_slice()));
        Some(sk::for_session(&self.skill_sources(), &SessionScope { agent: scope.agent, cwd: &scope.cwd, group: scope.group.as_deref(), canvas_agent }))
    }

    /// The open hint when its terminal has the keyboard (a dialog hides it).
    pub fn slash_hint(&self) -> Option<&Hint> {
        let hint = self.slash.open.as_ref()?;
        let shown = self.modals.is_empty() && self.focus == crate::app::Focus::Terminal && self.focused_term.as_deref() == Some(hint.term.as_str()) && self.owned_alive(&hint.term);
        shown.then_some(hint)
    }

    /// The open hint's skills, best first.
    pub fn slash_matches(&self) -> Vec<SessionSkill> {
        let Some(hint) = self.slash_hint() else { return Vec::new() };
        rank(self.session_skills(&hint.term).unwrap_or_default(), &hint.query)
    }

    /// What the open hint shows (`None`: nothing, as when no name matches).
    pub fn slash_body(&self) -> Option<Body> {
        let hint = self.slash_hint()?;
        let matches = self.slash_matches();
        if !matches.is_empty() {
            return Some(Body::Skills(matches));
        }
        match &self.skills.sources {
            None => Some(Body::Loading),
            Some(Err(why)) if hint.query.is_empty() => Some(Body::Failed(why.clone())),
            _ => None,
        }
    }

    /// A key terminal `id` is about to get (as sent: `key`, `mods`).
    pub(crate) fn slash_key(&mut self, id: &str, key: &Key, mods: u8) {
        let chord = mods & (MOD_CTRL | MOD_ALT) != 0;
        match key {
            Key::Char(c) if !chord => self.slash_char(id, *c),
            // Ctrl+C and Enter leave the agents' input line empty.
            Key::Char('c' | 'C') if mods == MOD_CTRL => self.slash_reset(id),
            Key::Enter if mods == 0 => self.slash_reset(id),
            Key::Backspace if !chord => {
                // Text the client could not follow stays unknown.
                if let Some(line) = self.slash.lines.get_mut(id).filter(|l| !l.ends_with(UNKNOWN)) {
                    line.pop();
                }
                let erased = match self.slash.open.as_mut() {
                    Some(hint) if hint.term == id => hint.query.pop().is_some(),
                    _ => false,
                };
                if !erased {
                    self.slash.open = None;
                }
            }
            Key::Esc => self.slash.open = None,
            // Shift+Enter and the like: a new line in the agent's input.
            Key::Enter => self.slash_char(id, '\n'),
            _ => self.slash_unknown(id),
        }
    }

    /// A character typed into terminal `id`.
    pub(crate) fn slash_char(&mut self, id: &str, c: char) {
        // A hint of another terminal (the keyboard moved without leaving the terminals) ends.
        if self.slash.open.as_ref().is_some_and(|h| h.term != id) {
            self.slash.open = None;
        }
        match self.slash.open.as_mut() {
            Some(hint) if name_char(c) => hint.query.push(c),
            Some(_) => self.slash.open = None,
            None => {
                let line = self.slash.lines.get(id).map(String::as_str).unwrap_or_default();
                if c == '/' && line.chars().last().is_none_or(char::is_whitespace) && self.slash_scope(id).is_some() {
                    self.slash_open(id);
                }
            }
        }
        let line = self.slash.lines.entry(id.to_owned()).or_default();
        line.push(c);
        if line.len() > MAX_LINE {
            let tail: String = line.chars().rev().take(MAX_LINE / 8).collect::<Vec<_>>().into_iter().rev().collect();
            *line = format!("{UNKNOWN}{tail}");
        }
    }

    /// Input terminal `id`'s line cannot be followed through (a paste, a cursor move, history).
    pub(crate) fn slash_unknown(&mut self, id: &str) {
        if self.slash.open.as_ref().is_some_and(|h| h.term == id) {
            self.slash.open = None;
        }
        let line = self.slash.lines.entry(id.to_owned()).or_default();
        if !line.ends_with(UNKNOWN) {
            line.push(UNKNOWN);
        }
    }

    /// Terminal `id`'s input line is empty again (Enter, Ctrl+C, a restart).
    pub(crate) fn slash_reset(&mut self, id: &str) {
        self.slash.lines.remove(id);
        self.slash.open = None;
    }

    /// Opens the hint on terminal `id` (where its screen leaves room, decided
    /// now: the agent's own `/` menu is not drawn yet) and lists the skills
    /// when needed.
    pub fn slash_open(&mut self, id: &str) {
        let below = self.slash_below(id);
        self.slash.open = Some(Hint { term: id.to_owned(), query: String::new(), below });
        self.slash_listing(id);
    }

    /// Whether the hint goes to the bottom of terminal `id`: its input line
    /// is too high for the hint over it (a short conversation of an agent
    /// that draws below what it said, as Copilot and Claude Code do) and the
    /// rows below it are free.
    fn slash_below(&self, id: &str) -> bool {
        let Some(inner) = self.layout.tiles.iter().find(|(t, _, _)| t == id).map(|(_, _, inner)| *inner) else { return false };
        let Some(input) = self.input_row(id, inner) else { return false };
        let tall = (MAX_ROWS as u16 + 2).min(inner.height);
        let over = input >= inner.y + tall + INPUT_ROWS;
        let under = input + 1 < inner.bottom().saturating_sub(tall);
        !over && under
    }

    /// The screen row of terminal `id`'s input: its cursor's, else its last
    /// row with text (agents that hide the cursor keep their input box and
    /// status line at the end of what they draw).
    fn input_row(&self, id: &str, inner: Rect) -> Option<u16> {
        let view = self.views.get(id)?;
        let first = view.first_row(inner.height);
        let end = first.saturating_add(inner.height).min(view.rows.max(view.lines.len() as u16));
        let row = match view.cursor {
            Some((_, row)) => row,
            None => (first..end).rev().find(|&row| view.lines.get(row as usize).is_some_and(|runs| runs.iter().any(|run| !run.text.trim().is_empty())))?,
        };
        (row >= first && row < end).then(|| inner.y + (row - first))
    }

    /// Lists the skills again when there is no listing, it is old, or (a
    /// little later) it has no project for terminal `id`'s folder (a session
    /// started since).
    fn slash_listing(&mut self, id: &str) {
        let age = self.skills.listed_at.map(|at| at.elapsed());
        let cwd = self.slash_scope(id).map(|s| s.cwd).unwrap_or_default();
        let listed = |sources: &[SkillSource]| cwd.trim().is_empty() || sources.iter().any(|s| matches!(&s.kind, SourceKind::Project { root } if sk::at_or_above(&cwd, root)));
        let unlisted = matches!(&self.skills.sources, Some(Ok(sources)) if !listed(sources));
        let again = age.is_none_or(|age| age >= STALE || (unlisted && age >= UNLISTED));
        if !self.skills.loading && (self.skills.sources.is_none() || again) {
            self.refresh_skill_sources();
        }
    }

    /// A click on the hint's row `index`: types the rest of what its agent
    /// calls it (over what was typed after `/`), never Enter.
    pub fn slash_pick(&mut self, index: usize) {
        let Some(hint) = self.slash_hint().cloned() else { return };
        let Some(skill) = self.slash_matches().into_iter().nth(index) else { return };
        self.slash.open = None;
        self.needs_draw = true;
        if !self.connected {
            return self.notify("Offline: input not sent.", true);
        }
        let id = hint.term;
        let line = self.slash.lines.entry(id.clone()).or_default();
        for _ in hint.query.chars() {
            line.pop();
        }
        line.push_str(&skill.call);
        let keys = hint.query.chars().map(|_| Key::Backspace).chain(skill.call.chars().map(Key::Char));
        for key in keys {
            self.send(ClientMsg::Input { id: id.clone(), input: Input::Key { key, mods: 0 } });
        }
    }
}

/// Draws the open hint at the top-right (or bottom-right) corner of its
/// terminal, as wide as its rows need (after the terminals and their links:
/// its text is not the terminal's).
pub fn draw(app: &mut App, buf: &mut Buffer) {
    let Some(hint) = app.slash_hint().cloned() else { return };
    let Some(inner) = app.layout.tiles.iter().find(|(id, _, _)| *id == hint.term).map(|(_, _, inner)| *inner) else { return };
    let Some(body) = app.slash_body() else { return };
    if inner.width < MIN_WIDTH || inner.height < MIN_HEIGHT {
        return;
    }
    let widest = inner.width.saturating_sub(2).min(MAX_WIDTH) as usize;
    let room = inner.height as usize - 3;
    let (rows, more, count) = match &body {
        Body::Skills(skills) => {
            let fit = if skills.len() <= MAX_ROWS.min(room) { skills.len() } else { MAX_ROWS.min(room) - 1 };
            (fit, skills.len() - fit, Some(skills.len()))
        }
        _ => (1, 0, None),
    };
    let title = format!(" ✦ /{} ", truncate(&hint.query, widest.saturating_sub(18).max(4)));
    let label = count.map(|n| format!(" {n} skill{} ", if n == 1 { "" } else { "s" })).unwrap_or_default();
    // As wide as the title and the rows need (names, then descriptions up to a column's width).
    let name_w = match &body {
        Body::Skills(skills) => skills.iter().take(rows).map(|s| text_width(&s.call)).max().unwrap_or(0).min(40),
        _ => 0,
    };
    let content = match &body {
        Body::Loading => text_width("Loading skills…"),
        Body::Failed(why) => text_width(why) + 2,
        Body::Skills(skills) => name_w + skills.iter().take(rows).map(|s| text_width(&s.skill.description).min(MAX_DESCRIPTION) + 2).max().unwrap_or(0),
    };
    let width = (content + 4).max(text_width(&title) + text_width(&label) + 6).max(MIN_WIDTH as usize - 2).min(widest) as u16;
    let lines = rows + usize::from(more > 0);
    let (w, h) = (width as i32, lines as i32 + 2);
    let x = inner.right() as i32 - w - 1;
    let y = if hint.below { (inner.bottom() as i32 - h).max(inner.y as i32) } else { inner.y as i32 };
    let bg = |style: Style| style.bg(MODAL);
    fill(buf, x, y, w, h, bg(Style::default()), inner);
    outline(buf, x, y, w, h, &ROUND, bg(fg(PURPLE)), inner);
    // A press anywhere on the box stays there (rows register their own target first).
    let frame = Hit::SlashHint;
    let title_end = put(buf, x + 2, y, &title, bg(bold(PURPLE)), inner);
    let at = x + w - 2 - text_width(&label) as i32;
    if !label.is_empty() && at > title_end {
        put(buf, at, y, &label, bg(fg(MUTED)), inner);
    }
    let (left, right) = (x + 2, x + w - 2);
    match body {
        Body::Loading => {
            put(buf, left, y + 1, &truncate("Loading skills…", (right - left) as usize), bg(fg(MUTED)), inner);
        }
        Body::Failed(why) => {
            put(buf, left, y + 1, &truncate(&format!("⚠ {why}"), (right - left) as usize), bg(fg(ATTENTION)), inner);
        }
        Body::Skills(skills) => {
            let name_w = name_w.min((right - left) as usize);
            for (i, skill) in skills.iter().take(rows).enumerate() {
                let row = y + 1 + i as i32;
                put(buf, left, row, &truncate(&skill.call, name_w), bg(bold(TEXT)), inner);
                let start = left + name_w as i32 + 2;
                if start < right && !skill.skill.description.is_empty() {
                    let line = skill.skill.description.split_whitespace().collect::<Vec<_>>().join(" ");
                    put(buf, start, row, &truncate(&line, (right - start) as usize), bg(fg(MUTED)), inner);
                }
                app.layout.hits.push((Rect::new((x + 1) as u16, row as u16, width - 2, 1), Hit::SlashSkill(i)));
            }
            if more > 0 {
                put(buf, left, y + 1 + rows as i32, &truncate(&format!("+{more} more · keep typing"), (right - left) as usize), bg(fg(MUTED)), inner);
            }
        }
    }
    app.layout.hits.push((Rect::new(x as u16, y as u16, width, h as u16), frame));
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crossbeam_channel::{Receiver, bounded, unbounded};

    use super::*;
    use crate::app::{AppEvent, Focus};
    use crate::conn::Conn;
    use crate::doc::Doc;
    use crate::input::{InputEvent, KeyCode, KeyEvent, Modifiers};
    use crate::protocol::TermInfo;
    use crate::rpc::Request;
    use crate::skills::tests::Skills;
    use crate::sync::Opened;
    use canvas_model::skills::{SkillSource, SourceKind, SourceSkill};

    struct Rig {
        app: App,
        sent: Receiver<ClientMsg>,
        events: Receiver<AppEvent>,
        backend: Arc<Skills>,
    }

    fn skill(name: &str, folder: &str, agents: &[AgentKind]) -> SourceSkill {
        SourceSkill { name: name.into(), description: format!("{name}: what it does"), folder: folder.into(), agents: agents.to_vec(), ..Default::default() }
    }

    fn listing() -> Vec<SkillSource> {
        let all = crate::agents::ALL;
        let source = |kind: SourceKind, skills: Vec<SourceSkill>| SkillSource { kind, path: String::new(), agents: all.to_vec(), skills, folders: Vec::new(), problem: String::new() };
        let plugin = r"C:\home\plugin\skills";
        vec![
            source(SourceKind::Canvas, vec![skill("canvas-events", plugin, &all), skill("canvas-notes", plugin, &all), skill("canvas-todos", plugin, &all)]),
            source(SourceKind::Project { root: r"C:\repos\app".into() }, vec![skill("review", r"C:\repos\app\.claude\skills", &all), skill("ci", r"C:\repos\app\.github\skills", &[AgentKind::Copilot])]),
            source(SourceKind::Personal { agent: AgentKind::Claude }, vec![skill("tidy", r"C:\u\.claude\skills", &[AgentKind::Claude])]),
        ]
    }

    /// Claude Code in `C:\repos\app` (terminal "t", with the keyboard),
    /// Copilot there too ("cp") and a shell box "sh"; `listed`: the skills
    /// are listed already.
    fn rig(listed: bool) -> Rig {
        let (tx, sent) = bounded(256);
        let (_service, service_rx) = bounded(1);
        let (app_tx, events) = unbounded();
        let backend = Arc::new(Skills::default());
        let mut doc = Doc::default();
        doc.nodes.push(serde_json::from_value(serde_json::json!({ "id": "t", "kind": "session", "name": "t", "x": 0, "y": 0, "agent": "claude", "cwd": r"C:\repos\app" })).unwrap());
        doc.nodes.push(serde_json::from_value(serde_json::json!({ "id": "cp", "kind": "session", "name": "cp", "x": 0, "y": 20, "agent": "copilot", "cwd": r"C:\repos\app" })).unwrap());
        doc.nodes.push(serde_json::from_value(serde_json::json!({ "id": "sh", "kind": "session", "name": "sh", "x": 40, "y": 0, "command": ["pwsh"] })).unwrap());
        let mut app = App::new(Conn::detached(tx, service_rx), backend.clone(), Opened::detached(doc), false, ".".into(), app_tx, None);
        for id in ["t", "cp", "sh"] {
            app.terms.insert(id.into(), TermInfo { id: id.into(), alive: true, ..Default::default() });
        }
        app.focused_term = Some("t".into());
        app.focus = Focus::Terminal;
        if listed {
            app.skills.sources = Some(Ok(listing()));
            app.skills.listed_at = Some(std::time::Instant::now());
        }
        Rig { app, sent, events, backend }
    }

    fn press(app: &mut App, code: KeyCode, modifiers: Modifiers) {
        app.on_input(vec![InputEvent::Key(KeyEvent::new(code, modifiers))]);
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c), Modifiers::NONE);
        }
    }

    fn keys(rig: &Rig) -> Vec<Key> {
        rig.sent
            .try_iter()
            .filter_map(|m| match m {
                ClientMsg::Input { input: Input::Key { key, .. }, .. } => Some(key),
                _ => None,
            })
            .collect()
    }

    fn names(app: &App) -> Vec<String> {
        app.slash_matches().into_iter().map(|s| s.skill.name).collect()
    }

    fn query(app: &App) -> Option<String> {
        app.slash_hint().map(|h| h.query.clone())
    }

    #[test]
    fn slash_lists_the_sessions_skills_narrowed_as_you_type() {
        let mut r = rig(true);
        typed(&mut r.app, "/");
        assert_eq!(query(&r.app).as_deref(), Some(""));
        assert_eq!(names(&r.app), ["canvas-events", "canvas-notes", "canvas-todos", "review", "tidy"], "Claude Code's: not Copilot's ci");
        typed(&mut r.app, "no");
        assert_eq!(names(&r.app), ["canvas-notes"]);
        typed(&mut r.app, "x");
        assert_eq!((query(&r.app).as_deref(), r.app.slash_body()), (Some("nox"), None), "nothing matches: hidden, still following");
        press(&mut r.app, KeyCode::Backspace, Modifiers::NONE);
        assert_eq!(names(&r.app), ["canvas-notes"], "Backspace widens it again");
        for _ in 0..2 {
            press(&mut r.app, KeyCode::Backspace, Modifiers::NONE);
        }
        assert_eq!(names(&r.app).len(), 5);
        press(&mut r.app, KeyCode::Backspace, Modifiers::NONE);
        assert_eq!(query(&r.app), None, "the / erased: closed");
        assert_eq!(keys(&r).len(), 8, "every key reached the agent");
        assert!(!r.backend.requests.lock().unwrap().iter().any(|q| matches!(q, Request::SkillSources { .. })), "a fresh listing is not asked again");
    }

    #[test]
    fn the_hint_opens_only_at_a_word_start_and_any_other_key_closes_it() {
        let mut r = rig(true);
        typed(&mut r.app, "src/");
        assert_eq!(query(&r.app), None, "inside a path");
        press(&mut r.app, KeyCode::Enter, Modifiers::NONE);
        typed(&mut r.app, "/c");
        assert_eq!(query(&r.app).as_deref(), Some("c"), "after Enter the line is empty");
        typed(&mut r.app, " ");
        assert_eq!(query(&r.app), None, "a space ends the name");
        typed(&mut r.app, "/");
        assert!(query(&r.app).is_some(), "after a space a word starts");
        for (code, modifiers) in [(KeyCode::Esc, Modifiers::NONE), (KeyCode::Tab, Modifiers::NONE), (KeyCode::Char('/'), Modifiers::NONE), (KeyCode::Up, Modifiers::NONE)] {
            press(&mut r.app, KeyCode::Char(' '), Modifiers::NONE);
            typed(&mut r.app, "/");
            assert!(query(&r.app).is_some());
            press(&mut r.app, code, modifiers);
            assert_eq!(query(&r.app), None, "{code:?} closes it");
        }
        // After Up (history) the line is unknown: no hint until a space or an empty line,
        // and Backspace does not make it known.
        typed(&mut r.app, "/");
        assert_eq!(query(&r.app), None);
        press(&mut r.app, KeyCode::Up, Modifiers::NONE);
        for _ in 0..3 {
            press(&mut r.app, KeyCode::Backspace, Modifiers::NONE);
        }
        typed(&mut r.app, "/");
        assert_eq!(query(&r.app), None, "Backspace over text the canvas never saw");
        press(&mut r.app, KeyCode::Char('c'), Modifiers::CONTROL);
        typed(&mut r.app, "/");
        assert!(query(&r.app).is_some(), "Ctrl+C empties the line");
        press(&mut r.app, KeyCode::Esc, Modifiers::NONE);
        r.app.on_input(vec![InputEvent::Paste("pasted".into())]);
        typed(&mut r.app, "/");
        assert_eq!(query(&r.app), None, "after a paste");
        typed(&mut r.app, " /");
        assert!(query(&r.app).is_some());
        r.app.paste_paths("t", &[r"C:\a file.txt".into()]);
        assert_eq!(r.app.slash.open, None, "a dropped file is a paste");
        // The keyboard moving to another agent's terminal (a click on its box): its own hint at once.
        typed(&mut r.app, " /");
        r.app.focused_term = Some("cp".into());
        typed(&mut r.app, "/");
        assert_eq!(r.app.slash.open.as_ref().map(|h| h.term.as_str()), Some("cp"), "the first / there opens its hint");
        assert!(names(&r.app).contains(&"ci".to_owned()), "Copilot's own: its .github skill");
        // Leaving the terminal closes it; a shell box never gets one.
        r.app.set_focus(Focus::Canvas);
        assert_eq!(r.app.slash.open, None);
        r.app.focused_term = Some("sh".into());
        r.app.set_focus(Focus::Terminal);
        typed(&mut r.app, "/");
        assert_eq!(r.app.slash.open, None, "a shell box");
    }

    #[test]
    fn rank_prefers_name_starts_then_word_starts_then_containing() {
        let skills: Vec<SessionSkill> = ["review", "zeta-every", "level", "Every", "canvas-events", "unrelated"].map(|n| SessionSkill { call: n.into(), skill: skill(n, "", &[]) }).to_vec();
        let ranked: Vec<String> = rank(skills.clone(), "EV").into_iter().map(|s| s.skill.name).collect();
        assert_eq!(ranked, ["Every", "canvas-events", "zeta-every", "level", "review"]);
        assert_eq!(rank(skills, "").len(), 6, "no name yet: every skill");
        // What its agent calls it counts too, and the skill's own name ranks it.
        let plugin = SessionSkill { call: "atelier:canvas-notes".into(), skill: skill("canvas-notes", "", &[]) };
        assert_eq!(rank(vec![plugin.clone()], "canvas-n"), std::slice::from_ref(&plugin));
        assert_eq!(rank(vec![plugin.clone()], "atel"), [plugin]);
    }

    #[test]
    fn a_click_types_the_rest_of_what_the_agent_calls_it_and_never_enter() {
        let mut r = rig(true);
        typed(&mut r.app, "/no");
        let _ = keys(&r);
        r.app.slash_pick(0);
        // Claude Code calls the canvas plugin's skills `atelier:<name>`.
        let mut expected = vec![Key::Backspace, Key::Backspace];
        expected.extend("atelier:canvas-notes".chars().map(Key::Char));
        assert_eq!(keys(&r), expected);
        assert_eq!(r.app.slash.open, None);
        assert_eq!(r.app.slash.lines.get("t").map(String::as_str), Some("/atelier:canvas-notes"));
        r.app.slash_pick(0);
        assert!(keys(&r).is_empty(), "closed: a stale click types nothing");
        // Copilot by its name; offline nothing is typed.
        r.app.focused_term = Some("cp".into());
        typed(&mut r.app, " /tod");
        let _ = keys(&r);
        r.app.slash_pick(0);
        assert_eq!(keys(&r).into_iter().filter_map(|k| if let Key::Char(c) = k { Some(c) } else { None }).collect::<String>(), "canvas-todos");
        typed(&mut r.app, " /rev");
        let _ = keys(&r);
        r.app.connected = false;
        r.app.slash_pick(0);
        assert!(keys(&r).is_empty() && r.app.slash.open.is_none(), "offline: closed, nothing sent");
    }

    #[test]
    fn opening_without_a_listing_asks_for_one_once_and_again_when_it_is_old() {
        let mut r = rig(false);
        typed(&mut r.app, "/");
        assert_eq!(r.app.slash_body(), Some(Body::Loading));
        typed(&mut r.app, "rev");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while r.app.skills.sources.is_none() {
            assert!(std::time::Instant::now() < deadline, "no listing");
            if let Ok(event) = r.events.recv_timeout(Duration::from_millis(50)) {
                r.app.on_app_event(event);
            }
        }
        let asked = |r: &Rig| r.backend.requests.lock().unwrap().iter().filter(|q| matches!(q, Request::SkillSources { .. })).count();
        assert_eq!(asked(&r), 1);
        assert_eq!(names(&r.app), ["review"], "the project's skill, from the listing");
        // Opened again while it is fresh: not asked again; once it is old: asked again.
        typed(&mut r.app, " /");
        assert_eq!(asked(&r), 1);
        r.app.skills.listed_at = std::time::Instant::now().checked_sub(STALE);
        typed(&mut r.app, " /");
        while asked(&r) < 2 || r.app.skills.loading {
            assert!(std::time::Instant::now() < deadline + Duration::from_secs(5), "not asked again");
            if let Ok(event) = r.events.recv_timeout(Duration::from_millis(50)) {
                r.app.on_app_event(event);
            }
        }
        assert_eq!(asked(&r), 2);
    }

    #[test]
    fn the_hint_is_drawn_inside_its_terminal_with_a_row_per_skill() {
        let mut r = rig(true);
        r.app.selection = vec!["t".into()];
        typed(&mut r.app, "/can");
        let area = Rect::new(0, 0, 160, 45);
        let mut buf = Buffer::empty(area);
        crate::ui::render(&mut r.app, &mut buf, area, None);
        let inner = r.app.layout.tiles.iter().find(|(id, _, _)| id == "t").map(|(_, _, inner)| *inner).expect("the tile");
        let rows: Vec<Rect> = r.app.layout.hits.iter().filter(|(_, h)| matches!(h, Hit::SlashSkill(_))).map(|(rect, _)| *rect).collect();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|row| row.x >= inner.x && row.right() <= inner.right() && row.y > inner.y), "{rows:?} in {inner:?}");
        let line = |y: u16| (inner.x..inner.right()).map(|x| buf[(x, y)].symbol().to_owned()).collect::<String>();
        assert!(line(inner.y).contains("✦ /can") && line(inner.y).contains("3 skills"), "{}", line(inner.y));
        assert!(line(rows[1].y).contains("atelier:canvas-notes"), "{}", line(rows[1].y));
        let click = |app: &mut App, x: u16, y: u16| {
            for kind in [crate::input::MouseEventKind::Down(crate::input::MouseButton::Left), crate::input::MouseEventKind::Up(crate::input::MouseButton::Left)] {
                app.on_mouse(crate::input::MouseEvent::at_cell(kind, x, y, Modifiers::NONE));
            }
        };
        // A press on the box's border stays there; a click on a row picks it.
        let _ = keys(&r);
        click(&mut r.app, rows[0].x + 4, inner.y);
        assert!(r.app.slash.open.is_some() && keys(&r).is_empty() && r.app.term_select.is_none(), "the box's title");
        click(&mut r.app, rows[2].x + 2, rows[2].y);
        let sent: String = keys(&r).into_iter().filter_map(|k| if let Key::Char(c) = k { Some(c) } else { None }).collect();
        assert_eq!(sent, "atelier:canvas-todos");
        assert_eq!(r.app.focus, Focus::Terminal);
        // A press elsewhere closes it.
        typed(&mut r.app, " /can");
        crate::ui::render(&mut r.app, &mut buf, area, None);
        click(&mut r.app, inner.x + 1, inner.bottom() - 1);
        assert_eq!(r.app.slash.open, None);
    }

    #[test]
    fn the_hint_keeps_away_from_the_input_line() {
        let mut r = rig(true);
        r.app.selection = vec!["t".into()];
        let area = Rect::new(0, 0, 160, 45);
        let text = |n: usize| -> Vec<Vec<crate::protocol::Run>> { (0..n).map(|i| vec![crate::protocol::Run { col: 0, text: format!("line {i}"), fg: 0, bg: 0, flags: 0, link: None }]).collect() };
        let open = |app: &mut App, lines: usize, cursor: Option<(u16, u16)>| {
            app.views.insert("t".into(), crate::app::TermView { cols: 60, rows: 40, lines: text(lines), cursor, ..Default::default() });
            crate::ui::render(app, &mut Buffer::empty(area), area, None);
            press(app, KeyCode::Enter, Modifiers::NONE);
            typed(app, "/");
            let hint = app.slash.open.clone().expect("open");
            crate::ui::render(app, &mut Buffer::empty(area), area, None);
            let inner = app.layout.tiles[0].2;
            let row = app.layout.hits.iter().find(|(_, h)| matches!(h, Hit::SlashSkill(_))).map(|(rect, _)| rect.y).unwrap();
            (hint.below, row > inner.y + inner.height / 2)
        };
        assert_eq!(open(&mut r.app, 6, None), (true, true), "a short conversation: under it, at the bottom");
        assert_eq!(open(&mut r.app, 40, None), (false, false), "a full screen: at the top, over what was said");
        assert_eq!(open(&mut r.app, 40, Some((2, 3))), (true, true), "a visible cursor near the top is the input");
    }
}
