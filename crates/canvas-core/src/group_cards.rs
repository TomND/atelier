//! What a group says when a tile (from far) or a frame (a factory from the
//! middle distance) stands for its boxes: a few rows of text, the same in
//! both clients. The rows come from the factory's page that the service sent
//! (`crate::works`) and from the group's boxes; nothing here is stored, and a
//! row's action only views.

use std::collections::{HashMap, HashSet};

use canvas_model::works::{FactoryPage, LoopState, PageTarget, RunState, RunView, calm};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::app::{App, CanvasHit};
use crate::dialogs::Action;
use crate::doc::{Group, Node, NodeKind};
use crate::levels::Level;
use crate::paint::{self, ACCENT, ATTENTION, FINISHED, GRAY, LOOP, MUTED, NEGATIVE, PANEL, TEXT, bold, fg, text_width};
use crate::paths::format_age;
use crate::status::Status;
use crate::view::{RenderMode, WRect};
use crate::works::data::{Condition, condition};

mod live;
pub use live::LiveRow;

/// A page that came longer ago than this, with no service since, is not the
/// state of now.
pub const OLD_AFTER_MS: u64 = 15 * 60_000;
/// Narrower rows show a mark and a number only.
const NARROW: u16 = 14;
/// Longest name of a run or a box in a row (cells).
const NAME: usize = 24;
/// A group nobody used for this long rests: its boxes make room (7 days).
pub const REST_AFTER_MS: u64 = 604_800_000;
/// A subagent box that ended this long ago goes on the shelf (a day).
pub const SHELF_AFTER_MS: u64 = 86_400_000;

const TODOS_UNKNOWN: &str = "? the todos cannot be read";
const NEEDS_UNKNOWN: &str = "? what needs you is not known";

/// Runs named in a goal's lane; the others are a number.
const LANE_RUNS: usize = 4;

/// What stands for a group's boxes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardKind {
    /// From far: the group.
    Tile,
    /// From the middle: a factory with its stages, goals, loops and sessions.
    Frame,
    /// From far, a group that holds groups: only its badge, on the title row
    /// (the groups in it cover the rest).
    Outline,
    /// From the middle, a group that rests: one quiet row (and the boxes that
    /// need you, drawn as boxes).
    Resting,
}

/// A group's tile or frame, over the group's area.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupCard {
    pub group: String,
    pub kind: CardKind,
    /// The group's rectangle (world units).
    pub rect: WRect,
    /// The rows that are painted (none in a window when the group is lower
    /// than a title and a row): a click finds these and no others.
    pub rows: Vec<CardRow>,
    /// What needs the person, failed or is not known, before the name on the
    /// title row, when no row says it (empty: nothing, or a row does).
    pub badge: Vec<(String, Style)>,
}

impl GroupCard {
    pub fn badge_text(&self) -> String {
        self.badge.iter().map(|(t, _)| t.as_str()).collect()
    }

    /// The row at a cell row below the group's top edge (the first is under the title).
    pub fn row_at(&self, down: i32) -> Option<&CardRow> {
        self.rows.get(usize::try_from(down - 1).ok()?)
    }
}

/// Whether a window paints a row in a group of `w` x `h` cells: whole cells
/// only, inside the outline.
pub fn row_fits(w: f32, h: f32) -> bool {
    h >= 2.0 && w >= pad(w.round() as i32) as f32 + 1.5
}

/// Free cells left and right of a row in a group `w` cells wide (with the border).
pub fn pad(w: i32) -> i32 {
    if w >= 20 { 2 } else { 1 }
}

/// One line of a tile or frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardRow {
    pub parts: Vec<(String, Style)>,
    /// What a click on it views (`None`: it selects the group).
    pub action: Option<Action>,
}

impl CardRow {
    pub fn text(&self) -> String {
        self.parts.iter().map(|(t, _)| t.as_str()).collect()
    }

    pub fn width(&self) -> usize {
        self.parts.iter().map(|(t, _)| text_width(t)).sum()
    }
}

/// A box of the group, as its rows use it.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxFact {
    pub id: String,
    pub name: String,
    pub status: Status,
    /// It repeats on a schedule that is active now ([`App::node_loop`]).
    pub looping: bool,
}

/// What is known of a group: a factory's page, or only its boxes.
#[derive(Clone, Debug, Default)]
pub struct Facts<'a> {
    pub page: Option<&'a FactoryPage>,
    /// The factories in this one that its frame stands for.
    pub inner: Vec<&'a FactoryPage>,
    /// The service is away, or its first page is on its way: no page says nothing.
    pub blind: bool,
    /// The service's clock (the page's times are of it).
    pub now: u64,
    /// The service answers, so a page without a time of its own is of now.
    pub connected: bool,
    /// When the page was sent.
    pub sent_ms: u64,
    pub boxes: Vec<BoxFact>,
    pub passive: usize,
    pub shelf: Shelf,
    /// Sessions and automations of which nothing is known (a subagent's box
    /// often outlives what is known of it).
    pub lost: usize,
    /// The group rests: since when ("unused 12d").
    pub rest: Option<String>,
}

/// Something the person must see at every level: a mark with words, and with
/// a number only.
struct Mark {
    wide: String,
    short: String,
    style: Style,
    action: Option<Action>,
}

/// The marks in `cols` cells: with words, from the last one on as marks and
/// numbers, then closer together, then marks alone. The first goes last.
fn pack(marks: &[Mark], cols: usize) -> Vec<(String, Style)> {
    let width = |parts: &[(String, Style)]| parts.iter().map(|(t, _)| text_width(t)).sum::<usize>();
    if cols >= NARROW as usize {
        for wide in (1..=marks.len()).rev() {
            let parts = joined(marks.iter().enumerate().map(|(i, m)| (if i < wide { &m.wide } else { &m.short }.clone(), m.style)).collect());
            if width(&parts) <= cols {
                return parts;
            }
        }
    }
    let shorts = |space: &str| -> Vec<(String, Style)> { marks.iter().enumerate().map(|(i, m)| (format!("{}{}", if i > 0 { space } else { "" }, m.short), m.style)).collect() };
    let glyphs: Vec<(String, Style)> = marks.iter().map(|m| (m.short.chars().take(1).collect(), m.style)).collect();
    if let Some(parts) = [shorts(" "), shorts(""), glyphs.clone()].into_iter().find(|p| width(p) <= cols) {
        return parts;
    }
    glyphs.into_iter().take(cols).collect()
}

/// How far the page's facts can be trusted.
#[derive(Debug, PartialEq)]
enum News {
    Fresh,
    Old(String),
    Unknown,
}

/// A line before its width is known: whole, and as a mark and a number.
struct Line {
    wide: Vec<(String, Style)>,
    short: Option<(&'static str, String, Style)>,
    action: Option<Action>,
}

/// One line of a text from a file or a program: no control characters, and
/// never longer than a card can be wide.
fn clean(text: &str) -> String {
    if text.len() <= 400 && !text.chars().any(|c| c != ' ' && (c.is_whitespace() || c.is_control())) {
        return text.trim().to_owned();
    }
    text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| !c.is_control()).take(400).collect::<String>().trim().to_owned()
}

/// `parts` within `cols` cells: the part that does not fit ends with `…`.
fn fit(parts: Vec<(String, Style)>, cols: usize) -> Vec<(String, Style)> {
    let mut left = cols;
    let total: usize = parts.iter().map(|(t, _)| text_width(t)).sum();
    if total <= cols {
        return parts;
    }
    let mut out = Vec::new();
    for (text, style) in parts {
        let width = text_width(&text);
        // The cut shows, also when it falls between two parts.
        if width < left {
            left -= width;
            out.push((text, style));
            continue;
        }
        let cut = paint::truncate(&format!("{text}…"), left);
        if !cut.is_empty() {
            out.push((cut, style));
        }
        break;
    }
    out
}

/// "1 run", "3 runs".
fn count(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// "3 need you".
fn need_text(n: usize) -> String {
    if n == 1 { "1 needs you".into() } else { format!("{n} need you") }
}

/// "6 boxes".
fn boxes_text(n: usize) -> String {
    if n == 1 { "1 box".into() } else { format!("{n} boxes") }
}

/// Parts with ` · ` between them.
fn joined(items: Vec<(String, Style)>) -> Vec<(String, Style)> {
    let mut out: Vec<(String, Style)> = Vec::with_capacity(items.len() * 2);
    for item in items {
        if !out.is_empty() {
            out.push((" · ".into(), fg(MUTED)));
        }
        out.push(item);
    }
    out
}

fn loop_color(state: LoopState) -> Color {
    match state {
        LoopState::OnTime | LoopState::New | LoopState::Paused | LoopState::Unknown => GRAY,
        LoopState::Late => ATTENTION,
        LoopState::Missed | LoopState::Failed => NEGATIVE,
    }
}

fn run_state(state: RunState) -> (&'static str, &'static str, Color) {
    let (word, color) = match state {
        RunState::Running => ("running", TEXT),
        RunState::Idle => ("idle", GRAY),
        RunState::Paused => ("paused", GRAY),
        RunState::Held => ("held", ATTENTION),
        RunState::Stopped => ("stopped", GRAY),
        RunState::Failed => ("failed", NEGATIVE),
        RunState::Unknown => ("state not known", GRAY),
    };
    (state.glyph(), word, color)
}

/// A box's state on a card: its mark, word and colour (still: a card has no spinner).
fn box_state(status: Status) -> (&'static str, &'static str, Color) {
    match status {
        Status::Waiting => ("◆", "needs you", ATTENTION),
        Status::Failed => ("✗", "failed", NEGATIVE),
        Status::Interrupted => (canvas_model::status::INTERRUPTED_GLYPH, "interrupted", NEGATIVE),
        Status::Working | Status::Running | Status::Preparing | Status::Resuming => ("▶", "working", TEXT),
        Status::JustFinished => ("✓", "done", FINISHED),
        Status::External => ("↗", "open elsewhere", GRAY),
        Status::Unknown => ("?", "not known", GRAY),
        Status::Idle | Status::Stopped => ("○", "quiet", GRAY),
    }
}

impl Facts<'_> {
    /// Its page and those of the factories in it.
    fn pages(&self) -> impl Iterator<Item = &FactoryPage> {
        self.page.into_iter().chain(self.inner.iter().copied())
    }

    /// A factory whose todos cannot be read: what waits there is not known.
    fn todos_unknown(&self) -> bool {
        self.pages().any(|p| p.todos_unknown)
    }

    /// What can need the person is not all known, and why.
    fn needs_gap(&self) -> Option<&'static str> {
        if self.todos_unknown() { Some(TODOS_UNKNOWN) } else { self.pages().any(|p| p.needs_unknown).then_some(NEEDS_UNKNOWN) }
    }

    fn boxes_in(&self, status: Status) -> usize {
        self.boxes.iter().filter(|b| b.status == status).count()
    }

    /// What needs the person: the factory's list, and boxes that wait and are
    /// not on it.
    pub fn needs(&self) -> usize {
        let listed: HashSet<&str> = self.pages().flat_map(|p| &p.needs).flat_map(|n| std::iter::once(n).chain(&n.lines)).map(|n| n.node.as_str()).collect();
        let boxes = self.boxes.iter().filter(|b| b.status == Status::Waiting && !listed.contains(b.id.as_str())).count();
        boxes + self.pages().map(|p| (p.needs_total as usize).max(p.needs.len())).sum::<usize>()
    }

    /// Runs, loops and boxes that failed (a box of a failed run counts once),
    /// or a factory that did without one of them.
    fn failed(&self) -> usize {
        let runs: HashSet<&str> = self.pages().flat_map(|p| &p.failed).map(|r| r.node.as_str()).collect();
        let boxes = self.boxes.iter().filter(|b| b.status == Status::Failed && !runs.contains(b.id.as_str())).count();
        let of = |p: &FactoryPage| {
            let stages = p.stages.iter().map(|s| s.failed as usize).sum::<usize>();
            let loops = p.loops.iter().filter(|l| l.state == LoopState::Failed).count();
            ((p.failed_total as usize).max(p.failed.len()).max(stages) + loops).max(usize::from(p.state == RunState::Failed))
        };
        boxes + self.pages().map(of).sum::<usize>()
    }

    /// What the person must see at every level, the most important first.
    fn marks(&self) -> Vec<Mark> {
        let mut out = Vec::new();
        let mut add = |wide: String, short: String, style: Style, target: PageTarget| out.push(Mark { wide, short, style, action: self.open(target) });
        let needs = self.needs();
        if needs > 0 {
            add(format!("◆ {}", need_text(needs)), format!("◆{needs}"), bold(ATTENTION), PageTarget::None);
        }
        if self.pages().any(|p| p.emergency) {
            add("■ emergency stop".into(), "■".into(), bold(NEGATIVE), PageTarget::None);
        }
        // (The news of the factories in it when its own are fresh.)
        let news = std::iter::once(self.news()).chain(self.inner.iter().map(|p| self.news_of(p))).find(|n| *n != News::Fresh);
        if let Some(text) = news.as_ref().and_then(News::text) {
            add(text, "?".into(), fg(GRAY), PageTarget::Health);
        } else if let Some(gap) = self.needs_gap() {
            add(gap.into(), "?".into(), fg(GRAY), PageTarget::None);
        }
        let failed = self.failed();
        if failed > 0 {
            add(format!("✗ {failed} failed"), format!("✗{failed}"), fg(NEGATIVE), PageTarget::None);
        }
        for (status, n) in [(Status::Interrupted, self.boxes_in(Status::Interrupted)), (Status::Unknown, self.lost)] {
            let (glyph, word, color) = box_state(status);
            if n > 0 {
                add(format!("{glyph} {n} {word}"), format!("{glyph}{n}"), fg(color), PageTarget::None);
            }
        }
        out
    }

    /// The marks as one row of `cols` cells (`None`: nothing to say).
    fn marks_row(&self, cols: u16) -> Option<CardRow> {
        let marks = self.marks();
        let action = marks.first().filter(|_| cols > 0)?.action.clone();
        Some(CardRow { parts: pack(&marks, cols as usize), action })
    }

    /// As the Factory space judges the page, and old also when this window is
    /// offline for longer than [`OLD_AFTER_MS`].
    fn news(&self) -> News {
        match self.page {
            Some(page) => self.news_of(page),
            None if self.blind => News::Unknown,
            None => News::Fresh,
        }
    }

    fn news_of(&self, page: &FactoryPage) -> News {
        match calm::news(page, self.now) {
            calm::News::Unknown => News::Unknown,
            calm::News::Old { since_ms } | calm::News::Late { since_ms } => News::Old(format_age(self.now.saturating_sub(since_ms), self.now)),
            calm::News::Fresh if !self.connected && self.now.saturating_sub(self.sent_ms) > OLD_AFTER_MS => News::Old(format_age(self.sent_ms, self.now)),
            calm::News::Fresh => News::Fresh,
        }
    }

    /// Views the factory at a place of its page.
    fn open(&self, target: PageTarget) -> Option<Action> {
        self.page.map(|p| Action::OpenWorks { factory: p.id.clone(), target })
    }

    fn needs_line(&self, news: &News) -> Option<Line> {
        let needs = self.needs();
        if needs > 0 {
            let style = bold(ATTENTION);
            return Some(Line { wide: vec![(format!("◆ {}", need_text(needs)), style)], short: Some(("◆", needs.to_string(), style)), action: self.open(PageTarget::None) });
        }
        if *news == News::Fresh
            && let Some(gap) = self.needs_gap()
        {
            return Some(Line { wide: vec![(gap.into(), fg(GRAY))], short: None, action: self.open(PageTarget::None) });
        }
        // With old status, or none, nobody knows whether something waits.
        (*news == News::Fresh && self.boxes_in(Status::Unknown) == 0).then(|| Line { wide: vec![("nothing needs you".into(), fg(MUTED))], short: None, action: None })
    }

    fn news_line(&self, news: &News) -> Option<Line> {
        let age = if let News::Old(age) = news { age.clone() } else { String::new() };
        Some(Line { wide: vec![(news.text()?, fg(GRAY))], short: Some(("?", age, fg(GRAY))), action: self.open(PageTarget::Health) })
    }

    fn stages_line(&self) -> Option<Line> {
        let page = self.page.filter(|p| !p.stages.is_empty())?;
        let mut items = Vec::new();
        for stage in page.stages.iter().take(24) {
            let limit = if stage.limit > 0 { format!("/{}", stage.limit) } else { String::new() };
            items.push((format!("{} {}{limit}", clean(&stage.name), stage.running), fg(TEXT)));
            if stage.failed > 0 {
                items.push((format!("✗ {} failed", stage.failed), fg(NEGATIVE)));
            }
        }
        Some(Line { wide: joined(items), short: Some(("▶", self.runs().to_string(), fg(TEXT))), action: self.open(PageTarget::None) })
    }

    fn runs(&self) -> usize {
        self.page.map_or(0, |p| (p.runs_total as usize).max(p.runs.len()))
    }

    fn goals_line(&self) -> Option<Line> {
        let page = self.page?;
        let (goals, runs, failed) = (page.goals.len(), self.runs(), (page.failed_total as usize).max(page.failed.len()));
        if goals + runs + failed == 0 {
            return None;
        }
        let mut items = Vec::new();
        if goals > 0 {
            items.push((count(goals, "goal"), fg(TEXT)));
        }
        items.push((count(runs, "run"), fg(TEXT)));
        if failed > 0 {
            items.push((format!("✗ {failed} failed"), fg(NEGATIVE)));
        }
        Some(Line { wide: joined(items), short: Some(("●", runs.to_string(), fg(TEXT))), action: self.open(PageTarget::None) })
    }

    /// The loops by state, those that run as they should first; they are the
    /// first to go when the row is narrower than `cols`.
    fn loops_line(&self, cols: usize) -> Option<Line> {
        let page = self.page.filter(|p| !p.loops.is_empty())?;
        let mut items = Vec::new();
        let mut worst = LoopState::OnTime;
        for state in [LoopState::OnTime, LoopState::New, LoopState::Paused, LoopState::Unknown, LoopState::Late, LoopState::Missed, LoopState::Failed] {
            let n = page.loops.iter().filter(|l| l.state == state).count();
            if n > 0 {
                items.push((format!("{} {n} {}", state.glyph(), state.word()), fg(loop_color(state))));
                worst = state;
            }
        }
        while items.len() > 1 && joined(items.clone()).iter().map(|(t, _)| text_width(t)).sum::<usize>() > cols {
            items.remove(0);
        }
        let n = page.loops.iter().filter(|l| l.state == worst).count();
        // One loop in trouble: the row leads to it.
        let mut trouble = page.loops.iter().filter(|l| matches!(l.state, LoopState::Late | LoopState::Missed | LoopState::Failed));
        let target = match (trouble.next(), trouble.next()) {
            (Some(one), None) => PageTarget::Loop { id: one.id.clone() },
            _ => PageTarget::None,
        };
        Some(Line { wide: joined(items), short: Some((worst.glyph(), n.to_string(), fg(loop_color(worst)))), action: self.open(target) })
    }

    /// The boxes that repeat: near, each has its own ↻.
    fn looping_line(&self) -> Option<Line> {
        let n = self.boxes.iter().filter(|b| b.looping).count();
        let style = fg(LOOP);
        (n > 0).then(|| Line { wide: vec![(format!("↻ {n} looping"), style)], short: Some(("↻", n.to_string(), style)), action: None })
    }

    fn boxes_line(&self) -> Option<Line> {
        // (rank, mark, word, colour, how many); those that wait have their own row.
        let mut kinds: Vec<(&'static str, &'static str, Color, usize)> = Vec::new();
        for status in [Status::Working, Status::Failed, Status::Interrupted, Status::JustFinished, Status::Idle, Status::External, Status::Unknown] {
            let (glyph, word, color) = box_state(status);
            let n = self.boxes.iter().filter(|b| box_state(b.status).1 == word).count();
            if n > 0 {
                kinds.push((glyph, word, color, n));
            }
        }
        let first = *kinds.first()?;
        let items = kinds.into_iter().map(|(glyph, word, color, n)| (format!("{glyph} {n} {word}"), fg(color))).collect();
        Some(Line { wide: joined(items), short: Some((first.0, first.3.to_string(), fg(first.2))), action: None })
    }

    /// Nothing runs, for the even use of a budget: until about when (0: not known).
    fn rests(&self) -> Option<u64> {
        let page = self.page.filter(|_| self.runs() == 0 && self.page.is_some_and(|p| p.state == RunState::Idle))?;
        calm::pause(page).map(|p| p.until_ms)
    }

    fn state_line(&self) -> Option<Line> {
        let page = self.page?;
        if let Some(until_ms) = self.rests() {
            let when = match until_ms {
                0 => "time not known".to_owned(),
                at if at <= self.now => "goes on soon".to_owned(),
                at => format!("goes on in {}", format_age(self.now, at)),
            };
            let glyph = calm::state(page).0;
            return Some(Line { wide: joined(vec![(format!("{glyph} waits"), fg(TEXT)), (when, fg(GRAY))]), short: Some((glyph, String::new(), fg(GRAY))), action: self.open(PageTarget::None) });
        }
        let (glyph, word, color) = run_state(page.state);
        let mut items = vec![(format!("{glyph} {word}"), fg(color))];
        if page.last_activity_ms > 0 {
            items.push((format_age(page.last_activity_ms, self.now), fg(MUTED)));
        }
        Some(Line { wide: joined(items), short: Some((glyph, String::new(), fg(color))), action: self.open(PageTarget::None) })
    }

    fn rest_line(&self) -> Option<Line> {
        let since = self.rest.as_ref()?;
        let text = format!("z resting · {} · {since}", boxes_text(self.boxes.len() + self.shelf.agents));
        Some(Line { wide: vec![(text, fg(MUTED))], short: Some(("z", String::new(), fg(MUTED))), action: None })
    }

    fn emergency_line(&self) -> Option<Line> {
        self.page.filter(|p| p.emergency)?;
        let style = bold(NEGATIVE);
        Some(Line { wide: vec![("■ emergency stop".into(), style)], short: Some(("■", String::new(), style)), action: self.open(PageTarget::None) })
    }

    /// A tile's lines, the most important first.
    fn lines(&self, cols: usize) -> Vec<Line> {
        let news = self.news();
        let fresh = news == News::Fresh;
        let mut out: Vec<Option<Line>> = vec![self.needs_line(&news), self.emergency_line(), self.news_line(&news)];
        // Why nothing runs says more than empty stages.
        let rests = fresh && self.rests().is_some();
        if rests {
            out.push(self.state_line());
        }
        if fresh {
            out.extend([self.stages_line(), self.goals_line()]);
        }
        // A factory's loops with their states, else the boxes that loop.
        out.push(self.loops_line(cols).filter(|_| fresh).or_else(|| self.looping_line()));
        out.push(self.boxes_line());
        if self.passive > 0 {
            let text = format!("◎ {} passive", self.passive);
            out.push(Some(Line { wide: vec![(text, fg(GRAY))], short: Some(("◎", self.passive.to_string(), fg(GRAY))), action: None }));
        }
        out.push(match self.rest {
            Some(_) => self.rest_line(),
            None => self.state_line().filter(|_| fresh && !rests),
        });
        out.into_iter().flatten().collect()
    }
}

impl News {
    fn text(&self) -> Option<String> {
        match self {
            News::Fresh => None,
            News::Old(age) => Some(format!("? status is old · {age}")),
            News::Unknown => Some("? status is not known".to_owned()),
        }
    }
}

impl Line {
    fn width(&self) -> usize {
        self.wide.iter().map(|(t, _)| text_width(t)).sum()
    }

    /// The line in `cols` cells (`None`: it says nothing in so few).
    fn row(self, cols: u16) -> Option<CardRow> {
        if cols >= NARROW {
            return Some(CardRow { parts: fit(self.wide, cols as usize), action: self.action });
        }
        let (glyph, number, style) = self.short?;
        let whole = format!("{glyph}{number}");
        // Without room for the number: the mark alone, never half a number.
        let text = if text_width(&whole) <= cols as usize { whole } else { glyph.to_owned() };
        (cols > 0).then(|| CardRow { parts: vec![(text, style)], action: self.action })
    }
}

/// What a tile says in `rows` rows of `cols` cells: what needs the person
/// first, so it is the last thing that goes when the tile is small.
/// When not every line fits, the first row has all that needs the person,
/// failed or is not known, and "nothing needs you" gives its row to a fact.
pub fn tile_rows(facts: &Facts, cols: u16, rows: u16) -> Vec<CardRow> {
    let mut lines = facts.lines(cols as usize);
    let mut out = Vec::new();
    if cols < NARROW || lines.len() > rows as usize || lines.iter().any(|l| l.width() > cols as usize) {
        out.extend(facts.marks_row(cols));
        // What that row says, and the calm line when a line is cut off.
        let news = facts.news();
        let said = [facts.needs_line(&news).filter(|_| facts.needs() > 0 || facts.needs_gap().is_some() || lines.len() > rows as usize), facts.emergency_line(), facts.news_line(&news)];
        let said: Vec<_> = said.into_iter().flatten().map(|l| l.wide).collect();
        lines.retain(|l| !said.contains(&l.wide));
    }
    out.extend(lines.into_iter().filter_map(|l| l.row(cols)));
    out.truncate(rows as usize);
    out
}

/// A goal's lane: its runs at work.
struct GoalLane<'a> {
    title: String,
    /// The goal's id (`None`: runs of no goal).
    goal: Option<&'a str>,
    count: usize,
    runs: Vec<&'a RunView>,
}

/// Only counts and the first few positions, never copies of run text or ages.
#[derive(Default)]
struct LaneIndex {
    count: usize,
    first: Vec<usize>,
}

fn index_lanes(page: &FactoryPage) -> Vec<LaneIndex> {
    let other = page.goals.len();
    let mut lanes: Vec<_> = (0..=other).map(|_| LaneIndex::default()).collect();
    let at = (other > 8).then(|| page.goals.iter().enumerate().map(|(i, g)| (g.id.as_str(), i)).collect::<HashMap<_, _>>());
    for (i, run) in page.runs.iter().enumerate() {
        let index = match &at {
            Some(at) => at.get(run.goal.as_str()).copied(),
            None => page.goals.iter().position(|goal| goal.id == run.goal),
        };
        let lane = &mut lanes[index.unwrap_or(other)];
        lane.count += 1;
        if lane.first.len() < LANE_RUNS { lane.first.push(i); }
    }
    lanes
}

/// The page is immutable between service messages. Hook pages also set arrived.
#[derive(Default)]
pub(crate) struct LaneCache {
    arrived: Option<std::time::Instant>,
    groups: HashMap<String, (usize, Vec<LaneIndex>)>,
}

impl LaneCache {
    pub(crate) fn clear(&mut self) { self.groups.clear(); }

    fn for_page(&mut self, page: &FactoryPage, arrived: Option<std::time::Instant>) -> &[LaneIndex] {
        if self.arrived != arrived {
            self.clear();
            self.arrived = arrived;
        }
        let (size, lanes) = self.groups.entry(page.group.clone()).or_default();
        if *size != page.runs.len() || lanes.len() != page.goals.len() + 1 {
            *size = page.runs.len();
            *lanes = index_lanes(page);
        }
        lanes
    }
}

impl Facts<'_> {
    /// The goals with runs, in the page's order, then the runs of no goal.
    fn lanes(&self, inline: bool, cached: Option<&[LaneIndex]>) -> Vec<GoalLane<'_>> {
        let Some(page) = self.page else { return Vec::new() };
        let local;
        let lanes = match cached {
            Some(lanes) => lanes,
            None => { local = index_lanes(page); &local }
        };
        lanes.iter().enumerate().filter_map(|(i, lane)| {
            let goal = page.goals.get(i);
            let count = lane.count.max(goal.map_or(0, |g| g.runs.len()));
            if count == 0 { return None; }
            let title = goal.map_or_else(|| "Other work".into(), |g| clean(&g.title));
            let runs = if inline { lane.first.iter().filter_map(|i| page.runs.get(*i)).collect() } else { Vec::new() };
            Some(GoalLane { title, goal: goal.map(|g| g.id.as_str()), count, runs })
        }).collect()
    }

    fn lane_row(&self, lane: &GoalLane, cols: usize) -> CardRow {
        let target = lane.goal.map_or(PageTarget::None, |id| PageTarget::Goal { id: id.to_owned() });
        let mut row = CardRow { parts: Vec::new(), action: self.open(target) };
        if cols < NARROW as usize {
            row.parts = fit(vec![(format!("●{}", lane.count), fg(TEXT))], cols);
            return row;
        }
        row.parts.push((paint::truncate(&lane.title, (cols * 2 / 5).max(8)), bold(TEXT)));
        let mut named = 0;
        for run in &lane.runs {
            let (glyph, color) = if run.error.is_empty() { ("●", ACCENT) } else { ("!", NEGATIVE) };
            let age = if run.since_ms > 0 { format!(" {}", format_age(run.since_ms, self.now)) } else { String::new() };
            let parts = [(format!("  {glyph} "), fg(color)), (paint::truncate(&clean(&run.title), NAME), fg(TEXT)), (age, fg(MUTED))];
            // What follows, "+N", keeps its place: room for four digits, so a
            // number that grows moves nothing.
            let rest = lane.count - named - 1;
            let more = if rest > 0 { text_width(&format!("  +{rest}")).max(7) } else { 0 };
            if row.width() + parts.iter().map(|(t, _)| text_width(t)).sum::<usize>() + more > cols {
                break;
            }
            row.parts.extend(parts);
            named += 1;
        }
        let rest = lane.count - named;
        if rest > 0 {
            let text = if named == 0 { format!("  ● {}", count(rest, "run")) } else { format!("  +{rest}") };
            row.parts.push((text, fg(MUTED)));
        }
        row.parts = fit(std::mem::take(&mut row.parts), cols);
        row
    }

    /// The first row of a frame: what needs the person, failed or is not
    /// known (in the factories in it too), and the stages.
    fn head_row(&self, news: &News, cols: u16) -> Option<CardRow> {
        let stopped = self.page.is_some_and(|p| p.emergency);
        let state = if *news == News::Fresh && !stopped { self.stages_line().filter(|_| self.rests().is_none()).or_else(|| self.state_line()) } else { None };
        self.marks_then(state, cols)
    }

    /// The marks, and `line` after them as far as there is room.
    fn marks_then(&self, line: Option<Line>, cols: u16) -> Option<CardRow> {
        let Some(mut row) = self.marks_row(cols) else { return line?.row(cols) };
        if let Some(line) = line.filter(|_| cols >= NARROW && row.width() + 4 < cols as usize) {
            row.parts.push((" · ".to_owned(), fg(MUTED)));
            row.parts.extend(line.wide);
            row.parts = fit(row.parts, cols as usize);
        }
        Some(row)
    }

    /// The boxes, those that need the person first.
    fn box_rows(&self, cols: usize, rows: usize) -> Vec<CardRow> {
        let rank = |s: Status| match s {
            Status::Waiting => 0,
            Status::Failed | Status::Interrupted => 1,
            Status::JustFinished => 2,
            Status::Working | Status::Running | Status::Preparing | Status::Resuming => 3,
            _ => 4,
        };
        let mut boxes: Vec<&BoxFact> = self.boxes.iter().collect();
        boxes.sort_by_key(|b| rank(b.status));
        let head = if cols >= NARROW as usize { "Sessions  " } else { "" };
        let row = |(i, b): (usize, &BoxFact)| {
            let (glyph, word, color) = box_state(b.status);
            // The name yields to the state's word. It is as short as a run's in a
            // goal's row: a whole one for every box is long to read, and to draw.
            let room = cols.saturating_sub(head.len() + 5 + word.len()).min(NAME);
            let mut parts = vec![(if i == 0 { head.to_owned() } else { " ".repeat(head.len()) }, bold(TEXT)), (format!("{glyph} "), fg(color)), (paint::truncate(&clean(&b.name), room), fg(TEXT))];
            if room > 0 {
                parts.push((format!(" · {word}"), fg(color)));
            }
            CardRow { parts: fit(parts, cols), action: Some(Action::Open(b.id.clone())) }
        };
        boxes.into_iter().take(rows).enumerate().map(row).collect()
    }

    fn shelf_row(&self, cols: u16) -> Option<CardRow> {
        let Shelf { runs, agents } = self.shelf;
        let mut items = Vec::new();
        if runs > 0 {
            items.push(format!("{runs} finished"));
        }
        if agents > 0 {
            items.push(count(agents, "subagent"));
        }
        if items.is_empty() {
            return None;
        }
        Line { wide: vec![(format!("≡ {}", items.join(" · ")), fg(MUTED))], short: Some(("≡", (runs + agents).to_string(), fg(MUTED))), action: self.open(PageTarget::None) }.row(cols)
    }
}

/// `row` with "+N more" at its end, within `cols`.
fn with_more(mut row: CardRow, more: usize, cols: usize) -> CardRow {
    let text = format!("  +{more} more");
    if more == 0 || text_width(&text) >= cols {
        return row;
    }
    row.parts = fit(row.parts, cols - text_width(&text));
    row.parts.push((text, fg(MUTED)));
    row
}

/// What a factory's frame says in `rows` rows of `cols` cells, in this order:
/// the stages (after what needs the person), a lane for each goal at work,
/// loops, sessions, the shelf. Each part gets one row first; what is left
/// goes to the goals, then to the sessions.
pub fn frame_rows(facts: &Facts, cols: u16, rows: u16) -> Vec<CardRow> {
    frame_with_runs(facts, cols, rows, false, None)
}

fn frame_with_runs(facts: &Facts, cols: u16, rows: u16, separate: bool, cached: Option<&[LaneIndex]>) -> Vec<CardRow> {
    if cols == 0 || rows == 0 {
        return Vec::new();
    }
    let (wide, budget) = (cols as usize, rows as usize);
    let news = facts.news();
    let fresh = news == News::Fresh;
    let head: Vec<CardRow> = facts.head_row(&news, cols).into_iter().collect();
    let lanes = if fresh { facts.lanes(!separate, cached) } else { Vec::new() };
    let mut goals: Vec<CardRow> = lanes.iter().take(budget).map(|l| {
        if !separate { return facts.lane_row(l, wide); }
        let action = facts.open(l.goal.map_or(PageTarget::None, |id| PageTarget::Goal { id: id.into() }));
        let parts = fit(vec![(l.title.clone(), bold(TEXT)), (format!("  ▶ {}", count(l.count, "run")), fg(ACCENT))], wide);
        CardRow { parts, action }
    }).collect();
    let mut goals_all = lanes.len();
    if fresh && goals.is_empty() && facts.page.is_some_and(|p| !p.goals.is_empty()) {
        let n = facts.page.map_or(0, |p| p.goals.len());
        let line = Line { wide: vec![(format!("○ {} · nothing in work", count(n, "goal")), fg(MUTED))], short: Some(("○", n.to_string(), fg(MUTED))), action: facts.open(PageTarget::None) };
        goals.extend(line.row(cols));
        goals_all = goals.len();
    }
    let loops: Vec<CardRow> = facts
        .loops_line(wide.saturating_sub(2))
        .filter(|_| fresh)
        .map(|mut l| {
            l.wide.insert(0, ("↻ ".into(), fg(TEXT)));
            l
        })
        .or_else(|| facts.looping_line())
        .and_then(|l| l.row(cols))
        .into_iter()
        .collect();
    let boxes = facts.box_rows(wide, budget);
    let shelf: Vec<CardRow> = facts.shelf_row(cols).into_iter().collect();
    // (its rows, how many it would have)
    let parts = [(head, 1), (goals, goals_all), (loops, 1), (boxes, facts.boxes.len()), (shelf, 1)];
    let mut given = [0usize; 5];
    let mut left = budget;
    for (i, (rows, _)) in parts.iter().enumerate() {
        given[i] = rows.len().min(1).min(left);
        left -= given[i];
    }
    for i in [1, 3] {
        let more = (parts[i].0.len() - given[i]).min(left);
        given[i] += more;
        left -= more;
    }
    let mut out = Vec::new();
    for ((rows, all), n) in parts.into_iter().zip(given) {
        for (i, row) in rows.into_iter().take(n).enumerate() {
            out.push(if i + 1 == n { with_more(row, all.saturating_sub(n), wide) } else { row });
        }
    }
    out
}

/// What stands before the name on a title row with `cols` cells for it: the
/// marks, and a group's boxes that loop. With words when those fit too.
fn badge(facts: &Facts, looping: bool, cols: usize) -> Vec<(String, Style)> {
    let mut marks = facts.marks();
    if let Some(Line { wide, short: Some((glyph, n, style)), action }) = facts.looping_line().filter(|_| looping) {
        marks.push(Mark { wide: wide.into_iter().map(|(t, _)| t).collect(), short: format!("{glyph}{n}"), style, action });
    }
    let short = marks.iter().map(|m| text_width(&m.short) + 1).sum::<usize>();
    pack(&marks, if short > cols { short } else { cols })
}

/// The one quiet row of a resting group, after what needs the person.
fn resting_rows(facts: &Facts, cols: u16, rows: u16) -> Vec<CardRow> {
    facts.marks_then(facts.rest_line(), cols).into_iter().take(rows as usize).collect()
}

/// Draws a card in the group's cells `(x, y, w, h)` (the border is the
/// group's), over the dot grid. In a card two rows high the row stands on the
/// bottom edge, as the title does on the top one.
pub fn draw_cells(card: &GroupCard, (x, y, w, h): (i32, i32, i32, i32), buf: &mut Buffer, clip: Rect) {
    // What may hold groups or boxes of its own is not covered.
    let solid = matches!(card.kind, CardKind::Tile | CardKind::Frame);
    if solid {
        paint::fill(buf, x + 1, y + 1, w - 2, h - 2, Style::default().bg(PANEL), clip);
    }
    let top = y + 1;
    for (i, row) in card.rows.iter().enumerate() {
        let (mut cx, cy) = (x + pad(w), top + i as i32);
        let edge = cy >= y + h - 1;
        if edge && pad(w) > 1 {
            paint::put(buf, cx - 1, cy, " ", Style::default(), clip);
        }
        for (text, style) in &row.parts {
            cx = paint::put(buf, cx, cy, text, if solid && !edge { style.bg(PANEL) } else { *style }, clip);
        }
        if edge && cx < x + w - 1 {
            paint::put(buf, cx, cy, " ", Style::default(), clip);
        }
    }
}

/// Finished work that a card counts and does not list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shelf {
    /// A factory's finished runs.
    pub runs: usize,
    /// Subagent boxes that ended long ago.
    pub agents: usize,
}

/// Every box by its id.
type ById<'a> = HashMap<&'a str, &'a Node>;

impl App {
    fn by_id(&self) -> ById<'_> {
        self.doc.nodes.iter().map(|n| (n.id.as_str(), n)).collect()
    }

    /// When a box was used last, as far as anything recorded it.
    fn last_use(&self, node: &Node, by_id: &ById) -> Option<u64> {
        let agent = self.agent_finished(node, by_id);
        let run = self.passive_view(node).map(|v| v.last_run_ms).filter(|ms| *ms > 0);
        node.last_used_ms.max(agent).max(run)
    }

    /// When a subagent box's subagent ended.
    fn agent_finished(&self, node: &Node, by_id: &ById) -> Option<u64> {
        if node.kind != NodeKind::Agent {
            return None;
        }
        self.summary_by(node, |id| by_id.get(id).copied())?.agents.iter().find(|a| Some(&a.key) == node.agent_key.as_ref())?.finished_ms
    }

    /// Whether anything at all was used last so long ago that a group could
    /// rest: without that no box needs its group (large canvases, each frame).
    fn any_old_use(&self, now: u64) -> bool {
        let old = |at: u64| at > 0 && now.checked_sub(at).is_some_and(|ago| ago >= REST_AFTER_MS);
        let by_id = std::cell::OnceCell::new();
        let last = |node: &Node| {
            if node.kind == NodeKind::Agent && node.parent.as_ref().is_some_and(|p| !self.sessions.contains_key(p)) {
                self.last_use(node, by_id.get_or_init(|| self.by_id()))
            } else {
                self.last_use(node, &HashMap::new())
            }
        };
        self.works.page.iter().flat_map(|p| &p.factories).any(|p| old(p.last_activity_ms)) || self.doc.nodes.iter().any(|n| last(n).is_some_and(old))
    }

    /// The groups that rest at `now`, with when they were used last: nothing
    /// in them (the groups in them too) was used, ran or changed for
    /// [`REST_AFTER_MS`]. A box that needs you does not end the rest; it is
    /// drawn all the same.
    pub fn resting_groups(&self, now: u64) -> HashMap<String, u64> {
        if let Some(known) = &self.levels.resting {
            return known.clone();
        }
        if self.demo || self.doc.groups.is_empty() || !self.any_old_use(now) {
            return HashMap::new();
        }
        // Each group's newest use; a use counts for the groups around it too.
        let mut used: HashMap<String, u64> = HashMap::new();
        let mut count = |group: &Group, at: u64| {
            for g in self.with_groups_around(group) {
                let last = used.entry(g.id.clone()).or_default();
                *last = (*last).max(at);
            }
        };
        // (First each group's own boxes: there are many, and few groups.)
        let (by_id, mut own) = (self.by_id(), HashMap::<&str, (&Group, u64)>::new());
        for (node, group) in self.boxes_in_groups() {
            if let Some(at) = self.last_use(node, &by_id) {
                let last = own.entry(&group.id).or_insert((group, at));
                last.1 = last.1.max(at);
            }
        }
        for (group, at) in own.into_values() {
            count(group, at);
        }
        for page in self.works.page.iter().flat_map(|p| &p.factories) {
            if let Some(group) = self.doc.group(&page.group).filter(|_| page.last_activity_ms > 0) {
                count(group, page.last_activity_ms);
            }
        }
        // A clock that went back is no rest: a use later than now is new.
        let mut resting: HashMap<String, u64> = used.into_iter().filter(|(_, at)| *at > 0 && now.checked_sub(*at).is_some_and(|ago| ago >= REST_AFTER_MS)).collect();
        resting.retain(|id, _| self.doc.group(id).is_some_and(|g| !g.is_automations() && !g.is_canvas_agents()));
        if resting.is_empty() {
            return resting;
        }
        // Whatever works, runs or has an open terminal keeps its groups awake.
        for (node, group) in self.boxes_in_groups() {
            let around = self.with_groups_around(group);
            if around.iter().any(|g| resting.contains_key(&g.id)) && (self.owned_alive(&node.id) || matches!(self.node_status_by(node, |id| by_id.get(id).copied()), Status::Working | Status::Running | Status::Preparing | Status::Resuming | Status::External)) {
                for g in around {
                    resting.remove(&g.id);
                }
            }
        }
        for page in self.works.page.iter().flat_map(|p| &p.factories).filter(|p| p.runs_total > 0 || !p.runs.is_empty()) {
            if let Some(group) = self.doc.group(&page.group) {
                for g in self.with_groups_around(group) {
                    resting.remove(&g.id);
                }
            }
        }
        resting
    }

    /// A group and the groups around it.
    fn with_groups_around<'a>(&'a self, group: &'a Group) -> Vec<&'a Group> {
        std::iter::successors(Some(group), |g| self.doc.parent_group(g)).collect()
    }

    /// When a resting group was used last (`None`: it does not rest).
    pub fn resting(&self, group: &Group, now: u64) -> Option<u64> {
        self.resting_groups(now).remove(&group.id)
    }

    /// The finished work of a group that its card only counts.
    pub fn shelf(&self, group: &Group, now: u64) -> Shelf {
        self.group_facts(group, now).shelf
    }

    /// The tiles and frames in view at this level (`now`: the clock ages are
    /// counted with), the largest group first; none when near.
    pub fn cards(&self, now: u64) -> Vec<GroupCard> {
        let level = self.canvas_level();
        if level == Level::Near || self.doc.groups.is_empty() {
            return Vec::new();
        }
        let resting = self.resting_groups(now);
        if level == Level::Middle && resting.is_empty() && !self.doc.groups.iter().any(|g| self.is_factory(&g.id)) {
            return Vec::new();
        }
        let framed = self.framed_groups();
        let offset = self.drag_offset();
        let (_, dragged) = crate::ui_canvas::dragged(self);
        let area = self.layout.canvas;
        // One look for each group, not for each box: there are many boxes.
        let around: HashMap<&str, &Group> = if level == Level::Middle { self.doc.groups.iter().filter_map(|g| Some((g.id.as_str(), self.factory_around(g)?))).collect() } else { HashMap::new() };
        // The boxes each card stands for.
        let mut boxes: HashMap<&str, Vec<&Node>> = HashMap::new();
        let by_id = self.by_id();
        for (node, own) in self.boxes_in_groups() {
            let group = around.get(own.id.as_str()).copied().unwrap_or(own);
            boxes.entry(&group.id).or_default().push(node);
        }
        let mut groups: Vec<&Group> = self.doc.groups.iter().filter(|g| !framed.contains(&g.id)).collect();
        groups.sort_by_key(|g| std::cmp::Reverse((g.w as i64) * (g.h as i64)));
        let gpu = self.render_mode == RenderMode::Gpu;
        let mut out: Vec<GroupCard> = Vec::new();
        // Marks that the title of a group in it covers, with the name of the group they are of, by the id of the one that covers them.
        let mut carried: Vec<(String, Vec<(String, Style)>)> = Vec::new();
        for group in groups {
            let (x, y, w, h) = self.group_screen(group);
            if x + w < area.x as i32 || x > area.right() as i32 || y + h < area.y as i32 || y > area.bottom() as i32 {
                continue;
            }
            let own = group.rect();
            let holds = |g: &Group| g.id != group.id && g.rect() != own && own.contains_rect(&g.rect());
            let kind = match level {
                Level::Far if self.doc.groups.iter().any(holds) => CardKind::Outline,
                Level::Far => CardKind::Tile,
                _ if resting.contains_key(&group.id) => CardKind::Resting,
                _ if self.is_factory(&group.id) => CardKind::Frame,
                _ => continue,
            };
            let mut facts = self.facts_of(group, boxes.remove(group.id.as_str()).unwrap_or_default().into_iter(), &by_id, now);
            facts.rest = resting.get(&group.id).map(|last| canvas_model::visual::unused_text(*last, now));
            if level == Level::Middle && facts.page.is_some() {
                let shown_here = |g: &&Group| framed.contains(&g.id) && self.factory_around(g).is_some_and(|f| f.id == group.id);
                facts.inner = self.doc.groups.iter().filter(shown_here).filter_map(|g| self.factory_of(&g.id)).collect();
            }
            let rect = WRect::from(own);
            // (Two rows high there is no inside: one row stands on the bottom edge.)
            let (cols, rows) = ((w - 2 * pad(w)).max(0) as u16, (h - 2).max(1) as u16);
            let scale = self.scale_f();
            // Reserve space for individual targets without losing the attention
            // row, stage, goal, loop or shelf summaries in a small group.
            let keep = if rows <= 5 { 1 } else if kind == CardKind::Tile { 4 } else { 5 };
            let live = facts.pages().filter(|p| facts.news_of(p) == News::Fresh).map(|p| p.runs.len().max(p.runs_total as usize)).sum::<usize>();
            let rich = facts.page.is_some_and(|p| p.chat.terminal || self.layout.factory_page.is_some()) && facts.news() == News::Fresh && cols >= 24 && rows >= 4;
            let reserve = if rich && kind == CardKind::Frame && live > 0 { rows.saturating_sub((rows / 2).clamp(3, 12)) }
                else if rich { live.min(rows.saturating_sub(6) as usize) as u16 }
                else { live.min(rows.saturating_sub(keep) as usize) as u16 };
            let budget = rows - reserve;
            let rows = match kind {
                CardKind::Outline => Vec::new(),
                _ if gpu && !row_fits(rect.w * scale, rect.h * scale) => Vec::new(),
                CardKind::Tile | CardKind::Frame if rich => live::band(self, &facts, kind, cols, budget),
                CardKind::Tile => tile_rows(&facts, cols, budget),
                CardKind::Frame => {
                    let mut cache = self.levels.lanes.borrow_mut();
                    let cached = facts.page.map(|p| cache.for_page(p, self.works.arrived));
                    frame_with_runs(&facts, cols, budget, reserve > 0, cached)
                }
                CardKind::Resting => resting_rows(&facts, cols, rows),
            };
            let mut card = GroupCard { group: group.id.clone(), kind, rect: if dragged.contains(&group.id) { rect.offset(offset) } else { rect }, rows, badge: Vec::new() };
            if card.rows.is_empty() {
                // A group drawn later on this title row covers it from there on.
                let cover = self.title_cover(group).filter(|_| level == Level::Far);
                let clear = cover.map_or(w - 4, |(_, left)| left - x - 3);
                let name = text_width(&group.name) as i32 + 9;
                card.badge = badge(&facts, kind == CardKind::Outline, (clear - name).max(0) as usize);
                let width = card.badge.iter().map(|(t, _)| text_width(t)).sum::<usize>() as i32;
                if let Some((cover, _)) = cover.filter(|_| width > clear.max(0)) {
                    let whose = (format!("{} ", paint::truncate(&clean(&group.name), 16)), fg(TEXT));
                    let marks = std::iter::once(whose).chain(card.badge.drain(..)).chain([(" │ ".to_owned(), fg(MUTED))]);
                    carried.push((cover.id.clone(), marks.collect()));
                }
            }
            // What it covers of the groups around it stands before its own.
            let before: Vec<(String, Style)> = carried.iter().filter(|(to, _)| *to == group.id).flat_map(|(_, marks)| marks.clone()).collect();
            card.badge.splice(0..0, before);
            out.push(card);
        }
        out
    }

    /// The first group in `group` that starts on its title row and is drawn
    /// over it (*Group selection* gives both the same edges), and its left cell.
    fn title_cover(&self, group: &Group) -> Option<(&Group, i32)> {
        let (own, (_, top, ..)) = (group.rect(), self.group_screen(group));
        let same_row = |g: &Group| if self.render_mode == RenderMode::Gpu { (g.y - group.y) as f32 * self.scale_f() < 1.0 } else { self.group_screen(g).1 == top };
        let inside = self.doc.groups.iter().filter(|g| g.id != group.id && g.rect() != own && own.contains_rect(&g.rect()) && same_row(g));
        inside.map(|g| (g, self.group_screen(g).0)).min_by_key(|(g, left)| (*left, std::cmp::Reverse(g.w as i64 * g.h as i64)))
    }

    /// What a click at a cell does when a row of a tile or frame is there
    /// (`None`: no row, or one that opens nothing).
    pub fn card_row_at(&self, x: u16, y: u16) -> Option<Action> {
        let CanvasHit::GroupBody(id) = self.canvas_hit(x, y) else { return None };
        let card = self.cards(self.visual_now()).into_iter().find(|c| c.group == id)?;
        let (left, top, w, _) = self.group_screen(self.doc.group(&id)?);
        let (right, down) = if self.render_mode == RenderMode::Gpu {
            // Rows are painted from the group's own edge, between cells too.
            let ((px, py), (gx, gy)) = (self.point_in(x, y), self.to_screen_f(card.rect.x, card.rect.y));
            ((px - gx).floor() as i32, (py - gy).floor() as i32)
        } else {
            (x as i32 - left, y as i32 - top)
        };
        let row = card.row_at(down)?;
        // Beside a row's text is the tile.
        let at = usize::try_from(right - pad(w)).ok()?;
        row.action.clone().filter(|_| at < row.width())
    }

    /// What is known of a group now: its own boxes (not those of a group in
    /// it) and, for a factory, its page.
    pub fn group_facts(&self, group: &Group, now: u64) -> Facts<'_> {
        let groups = self.doc.groups_by_node();
        self.facts_of(group, self.doc.nodes.iter().filter(|n| groups.get(n.id.as_str()).is_some_and(|g| g.id == group.id)), &self.by_id(), now)
    }

    fn facts_of<'a>(&'a self, group: &Group, boxes: impl Iterator<Item = &'a Node>, by_id: &ById, now: u64) -> Facts<'a> {
        let blind = matches!(condition(self), Condition::Waiting | Condition::Offline { .. });
        let mut facts = Facts {
            page: self.factory_of(&group.id),
            now: self.works.service_now(),
            connected: self.connected && !blind && (self.demo || crate::works::data::is_now(self)),
            sent_ms: self.works.page.as_ref().map_or(0, |p| p.sent_ms),
            blind,
            ..Facts::default()
        };
        facts.shelf.runs = facts.page.map_or(0, |p| p.finished_total as usize);
        for node in boxes {
            // Without a time nobody knows that it ended long ago: it stays a row.
            if self.agent_finished(node, by_id).is_some_and(|at| now.checked_sub(at).is_some_and(|ago| ago >= SHELF_AFTER_MS)) {
                facts.shelf.agents += 1;
                continue;
            }
            facts.passive += usize::from(node.kind == NodeKind::Session && node.passive.is_some());
            let status = self.node_status_by(node, |id| by_id.get(id).copied());
            facts.lost += usize::from(node.kind != NodeKind::Agent && status == Status::Unknown);
            facts.boxes.push(BoxFact { id: node.id.clone(), name: node.name.clone(), status, looping: self.node_loop(node).is_some() });
        }
        facts
    }
}

#[cfg(test)]
mod tests {
    use canvas_model::works::{Fresh, GoalView, LinkState, LinkView, LoopView, NeedView, PageSource, StageView};

    use super::*;

    const NOW: u64 = 100_000_000;

    fn texts(rows: &[CardRow]) -> Vec<String> {
        rows.iter().map(CardRow::text).collect()
    }

    fn boxed(id: &str, status: Status) -> BoxFact {
        BoxFact { id: id.into(), name: id.into(), status, looping: false }
    }

    /// An invented factory: two stages, three goals, five runs, five loops.
    fn paint_app() -> FactoryPage {
        let stage = |name: &str, running, limit| StageView { id: name.into(), name: name.into(), running, limit, ..Default::default() };
        let looped = |id: &str, state| LoopView { id: id.into(), name: id.into(), state, ..Default::default() };
        FactoryPage {
            id: "paint".into(),
            group: "g".into(),
            name: "Paint app".into(),
            source: PageSource::Engine,
            state: RunState::Running,
            needs_total: 3,
            stages: vec![stage("Write", 2, 2), stage("Check", 1, 1)],
            goals: (0..3).map(|i| GoalView { id: format!("PA-{i}"), title: format!("Goal {i}"), ..Default::default() }).collect(),
            runs_total: 5,
            loops: vec![looped("a", LoopState::OnTime), looped("b", LoopState::OnTime), looped("c", LoopState::OnTime), looped("d", LoopState::OnTime), looped("e", LoopState::Late)],
            last_activity_ms: NOW - 240_000,
            ..Default::default()
        }
    }

    fn facts(page: &FactoryPage) -> Facts<'_> {
        Facts { page: Some(page), now: NOW, connected: true, sent_ms: NOW, ..Default::default() }
    }

    #[test]
    fn a_factory_tile_says_four_things() {
        let page = paint_app();
        let rows = tile_rows(&facts(&page), 30, 6);
        assert_eq!(texts(&rows), ["◆ 3 need you", "Write 2/2 · Check 1/1", "3 goals · 5 runs", "✓ 4 on time · △ 1 late", "▶ running · 4m"]);
        // Too narrow for all loops: the late one stays.
        assert_eq!(texts(&tile_rows(&facts(&page), 16, 6))[3], "△ 1 late");
        // Each row views; the late loop's leads to it.
        assert_eq!(rows[3].action, Some(Action::OpenWorks { factory: "paint".into(), target: PageTarget::Loop { id: "e".into() } }));
        assert!(rows.iter().all(|r| matches!(r.action, Some(Action::OpenWorks { .. }))));
    }

    #[test]
    fn the_smallest_tile_still_says_needs_you() {
        let mut page = paint_app();
        assert_eq!(texts(&tile_rows(&facts(&page), 6, 1)), ["◆3"]);
        assert_eq!(texts(&tile_rows(&facts(&page), 1, 1)), ["◆"]);
        assert!(tile_rows(&facts(&page), 6, 0).is_empty() && tile_rows(&facts(&page), 0, 3).is_empty());
        for stage in &mut page.stages {
            stage.name = "漢\u{7}\n\u{1b}[31m".repeat(1_000);
        }
        for cols in 1..=40 {
            for (i, row) in tile_rows(&facts(&page), cols, 9).iter().enumerate() {
                assert!(row.width() <= cols as usize, "{cols}: {:?}", row.text());
                assert!(!row.text().chars().any(char::is_control));
                assert!(i > 0 || row.text().starts_with('◆'), "{cols}: {:?}", row.text());
            }
        }
    }

    #[test]
    fn a_planned_pause_is_a_wait_on_the_card() {
        let budget = |until_ms| canvas_model::works::BudgetView { agent: "claude".into(), rests: true, until_ms, reason: "it waits for the even use of the week".into(), ..Default::default() };
        let page = |until_ms| FactoryPage { state: RunState::Idle, needs_total: 0, runs_total: 0, health: canvas_model::works::HealthView { budgets: vec![budget(until_ms)], ..Default::default() }, ..paint_app() };
        let rests = page(NOW + 3 * 3_600_000);
        assert_eq!(texts(&tile_rows(&facts(&rests), 30, 9))[..2], ["nothing needs you", "⋯ waits · goes on in 3h"]);
        assert!(texts(&frame_rows(&facts(&rests), 60, 9))[0].contains("⋯ waits · goes on in 3h"));
        assert_eq!(texts(&tile_rows(&facts(&page(0)), 30, 9))[1], "⋯ waits · time not known");
        // The person's own work runs: the card says that.
        let own = FactoryPage { state: RunState::Running, runs_total: 1, ..rests };
        assert!(!texts(&tile_rows(&facts(&own), 30, 9)).iter().any(|t| t.contains("waits")));
    }

    #[test]
    fn nothing_to_say_is_calm() {
        let page = FactoryPage { needs_total: 0, ..paint_app() };
        let rows = tile_rows(&facts(&page), 30, 6);
        assert_eq!(rows[0].parts, [("nothing needs you".to_owned(), fg(MUTED))]);
        assert_eq!(rows[0].action, None);
    }

    #[test]
    fn old_status_is_not_shown_as_new() {
        let at = |ago: u64| FactoryPage { fresh: Fresh::At { ms: NOW - ago, old_after_ms: OLD_AFTER_MS }, needs_total: 0, ..paint_app() };
        let old = at(16 * 60_000);
        let mut f = facts(&old);
        f.boxes = vec![boxed("a", Status::Waiting)];
        assert_eq!(texts(&tile_rows(&f, 30, 6)), ["◆ 1 needs you", "? status is old · 16m"]);
        f.boxes.clear();
        assert_eq!(texts(&tile_rows(&f, 30, 6)), ["? status is old · 16m"], "nobody knows whether something waits");
        assert_eq!(facts(&at(OLD_AFTER_MS)).news(), News::Fresh, "exactly 15 minutes is not old");
        // A clock that is wrong, a word of a newer version: not known.
        for fresh in [Fresh::At { ms: NOW * 2, old_after_ms: OLD_AFTER_MS }, Fresh::Unknown] {
            let page = FactoryPage { fresh, ..paint_app() };
            assert_eq!(texts(&tile_rows(&facts(&page), 30, 6)), ["◆ 3 need you", "? status is not known"]);
        }
        // Live, but the service is gone, or its keeper is silent.
        let page = paint_app();
        assert_eq!(Facts { connected: false, sent_ms: NOW - 1_000_000, ..facts(&page) }.news(), News::Old("16m".into()));
        assert_eq!(Facts { sent_ms: NOW - 1_000_000, ..facts(&page) }.news(), News::Fresh);
        let mut page = paint_app();
        page.health.links = vec![LinkView { name: "keeper".into(), state: LinkState::Ok, seen_ms: NOW - 200_000, old_after_ms: 120_000, ..Default::default() }];
        assert_eq!(facts(&page).news(), News::Old("3m".into()));
    }

    #[test]
    fn a_plain_group_uses_its_sessions() {
        let f = Facts { boxes: vec![boxed("a", Status::Working), boxed("b", Status::Waiting), boxed("c", Status::Working), boxed("d", Status::Stopped)], passive: 1, ..Default::default() };
        assert_eq!(texts(&tile_rows(&f, 30, 6)), ["◆ 1 needs you", "▶ 2 working · ○ 1 quiet", "◎ 1 passive"]);
        assert_eq!(texts(&tile_rows(&f, 6, 6)), ["◆1", "▶2", "◎1"]);
    }

    /// Near, a looping box has its own ↻: the tile, the frame and the outline that stand for it say it too.
    #[test]
    fn looping_boxes_are_counted_where_they_are_not_drawn() {
        fn looped(id: &str) -> BoxFact {
            BoxFact { looping: true, ..boxed(id, Status::Idle) }
        }
        fn of(page: &FactoryPage) -> Facts<'_> {
            Facts { boxes: vec![looped("a")], ..facts(page) }
        }
        let mut f = Facts { boxes: vec![looped("a"), boxed("b", Status::Idle), looped("c")], ..Default::default() };
        assert_eq!(texts(&tile_rows(&f, 30, 6)), ["nothing needs you", "↻ 2 looping", "○ 3 quiet"]);
        // A low tile: the calm line goes first, what needs you never.
        assert_eq!(texts(&tile_rows(&f, 30, 1)), ["↻ 2 looping"]);
        assert_eq!(texts(&tile_rows(&f, 6, 1)), ["↻2"]);
        let title = |f: &Facts, cols| badge(f, true, cols).into_iter().map(|(t, _)| t).collect::<String>();
        assert_eq!((title(&f, 30), title(&f, 0)), ("↻ 2 looping".to_owned(), "↻2".to_owned()));
        f.boxes.push(boxed("d", Status::Waiting));
        assert_eq!(texts(&tile_rows(&f, 30, 2)), ["◆ 1 needs you", "↻ 2 looping"]);
        // A factory's own loops say more; without them, or with old status, the boxes do.
        let page = paint_app();
        assert!(!texts(&tile_rows(&of(&page), 30, 9)).iter().any(|t| t.contains("looping")));
        for page in [FactoryPage { loops: Vec::new(), ..paint_app() }, FactoryPage { fresh: Fresh::Unknown, ..paint_app() }] {
            assert!(texts(&tile_rows(&of(&page), 30, 9)).contains(&"↻ 1 looping".to_owned()));
            assert!(texts(&frame_rows(&of(&page), 60, 9)).contains(&"↻ 1 looping".to_owned()));
        }
    }

    #[test]
    fn a_box_on_the_factorys_list_counts_once() {
        let mut page = paint_app();
        page.needs_total = 1;
        page.needs = vec![NeedView { id: "n".into(), node: "a".into(), ..Default::default() }];
        let f = Facts { boxes: vec![boxed("a", Status::Waiting), boxed("b", Status::Waiting)], ..facts(&page) };
        assert_eq!(f.needs(), 2);
    }

    #[test]
    fn todos_that_cannot_be_read_show_at_every_size() {
        let page = FactoryPage { needs_total: 0, todos_unknown: true, ..paint_app() };
        let f = facts(&page);
        assert_eq!(texts(&tile_rows(&f, 40, 9))[0], TODOS_UNKNOWN);
        assert_eq!(texts(&tile_rows(&f, 40, 1)), [TODOS_UNKNOWN]);
        assert_eq!(texts(&tile_rows(&f, 6, 1)), ["?"]);
        assert!(texts(&frame_rows(&f, 60, 9))[0].starts_with(TODOS_UNKNOWN));
    }

    #[test]
    fn a_state_is_never_only_a_colour() {
        let marked = |text: &str| text.chars().next().is_some_and(|c| !c.is_ascii_alphanumeric()) && text.chars().any(|c| c.is_ascii_alphabetic());
        for state in [LoopState::New, LoopState::OnTime, LoopState::Late, LoopState::Missed, LoopState::Failed, LoopState::Paused, LoopState::Unknown] {
            let page = FactoryPage { loops: vec![LoopView { state, ..Default::default() }], ..Default::default() };
            let text = joined(facts(&page).loops_line(60).unwrap().wide)[0].0.clone();
            assert!(marked(&text), "{text}");
        }
        for state in [RunState::Running, RunState::Idle, RunState::Paused, RunState::Held, RunState::Stopped, RunState::Failed, RunState::Unknown] {
            let (glyph, word, _) = run_state(state);
            assert!(text_width(glyph) == 1 && !word.is_empty());
        }
        use Status::*;
        for status in [Working, Waiting, JustFinished, Idle, Running, External, Stopped, Failed, Preparing, Interrupted, Resuming, Unknown] {
            let f = Facts { boxes: vec![boxed("a", status)], ..Default::default() };
            let rows = texts(&tile_rows(&f, 40, 9));
            assert!(rows.iter().any(|t| marked(t)), "{status:?}: {rows:?}");
        }
    }

    /// [`paint_app`] with runs in two goals and in none, sessions and a shelf.
    fn busy() -> FactoryPage {
        let run = |id: &str, goal: &str| RunView { id: id.into(), title: format!("Run {id}"), goal: goal.into(), since_ms: NOW - 300_000, ..Default::default() };
        FactoryPage { runs: vec![run("1", "PA-0"), run("2", "PA-0"), run("3", "PA-2"), run("4", "")], finished_total: 38, needs_total: 0, ..paint_app() }
    }

    fn busy_facts(page: &FactoryPage) -> Facts<'_> {
        let boxes = vec![boxed("Ann", Status::Idle), boxed("Bo", Status::Waiting), boxed("Cy", Status::Working)];
        Facts { boxes, shelf: Shelf { runs: 38, agents: 4 }, ..facts(page) }
    }

    #[test]
    fn a_frame_shows_every_part() {
        let page = busy();
        let rows = texts(&frame_rows(&busy_facts(&page), 60, 14));
        assert_eq!(
            rows,
            [
                "◆ 1 needs you · Write 2/2 · Check 1/1",
                "Goal 0  ● Run 1 5m  ● Run 2 5m",
                "Goal 2  ● Run 3 5m",
                "Other work  ● Run 4 5m",
                "↻ ✓ 4 on time · △ 1 late",
                "Sessions  ◆ Bo · needs you",
                "          ▶ Cy · working",
                "          ○ Ann · quiet",
                "≡ 38 finished · 4 subagents",
            ]
        );
    }

    #[test]
    fn a_low_frame_keeps_one_row_for_each_part() {
        let page = busy();
        let all = busy_facts(&page);
        let rows = frame_rows(&all, 60, 5);
        assert_eq!(
            texts(&rows),
            ["◆ 1 needs you · Write 2/2 · Check 1/1", "Goal 0  ● Run 1 5m  ● Run 2 5m  +2 more", "↻ ✓ 4 on time · △ 1 late", "Sessions  ◆ Bo · needs you  +2 more", "≡ 38 finished · 4 subagents"]
        );
        // The rows that are left go to the goals, then to the sessions.
        assert_eq!(texts(&frame_rows(&all, 60, 8)).iter().filter(|t| t.contains("Run")).count(), 3);
        for cols in 1..=70 {
            for budget in 0..=12 {
                let rows = frame_rows(&all, cols, budget);
                assert!(rows.len() <= budget as usize && rows.iter().all(|r| r.width() <= cols as usize), "{cols} x {budget}: {:?}", texts(&rows));
                assert!(budget == 0 || rows[0].text().starts_with('◆'), "{cols} x {budget}");
            }
        }
    }

    #[test]
    fn large_rosters_count_even_the_last_run_and_only_collect_titles_for_inline_lanes() {
        for goals in [0, 2, 7, 40] {
            let mut page = paint_app();
            page.goals = (0..goals).map(|n| GoalView { id: format!("g{n}"), ..Default::default() }).collect();
            page.runs = (0..5_000).map(|n| RunView { goal: format!("g{}", n % (goals + 1)), id: format!("r{n}"), ..Default::default() }).collect();
            let before = facts(&page);
            let lanes = before.lanes(false, None);
            assert_eq!(lanes.len(), goals + 1);
            assert!(lanes.iter().all(|lane| lane.runs.is_empty()));
            assert_eq!(lanes.iter().map(|lane| lane.count).sum::<usize>(), 5_000);
            for (i, lane) in lanes.iter().enumerate() {
                assert_eq!(lane.count, (4_999 - i) / (goals + 1) + 1);
            }
            page.runs.last_mut().unwrap().goal.clear();
            let after = facts(&page);
            let lanes = after.lanes(true, None);
            assert_eq!(lanes.last().unwrap().count, 5_000_usize.div_ceil(goals + 1));
            assert_eq!(lanes[0].runs.len(), LANE_RUNS);
        }
    }

    #[test]
    fn a_run_in_no_goal_has_a_lane() {
        let page = busy();
        let all = facts(&page);
        let lanes = all.lanes(true, None);
        assert_eq!(lanes.iter().map(|l| (l.title.as_str(), l.goal, l.count)).collect::<Vec<_>>(), [("Goal 0", Some("PA-0"), 2), ("Goal 2", Some("PA-2"), 1), ("Other work", None, 1)]);
        assert_eq!(all.lane_row(&lanes[1], 60).action, Some(Action::OpenWorks { factory: "paint".into(), target: PageTarget::Goal { id: "PA-2".into() } }));
        // Many runs: four have a name, the others are a number that counts all of them.
        let run = |i: usize| RunView { id: i.to_string(), title: format!("R{i}"), ..Default::default() };
        let page = FactoryPage { runs: (0..5_000).map(run).collect(), ..paint_app() };
        let all = facts(&page);
        assert_eq!(all.lane_row(&all.lanes(true, None)[0], 60).text(), "Other work  ● R0  ● R1  ● R2  ● R3  +4996");
        assert_eq!(all.lane_row(&all.lanes(true, None)[0], 26).text(), "Other work  ● R0  +4999");
    }

    #[test]
    fn a_frame_with_old_status_shows_no_work() {
        let page = FactoryPage { fresh: Fresh::At { ms: NOW - 16 * 60_000, old_after_ms: OLD_AFTER_MS }, ..busy() };
        let rows = texts(&frame_rows(&busy_facts(&page), 60, 14));
        assert_eq!(rows[0], "◆ 1 needs you · ? status is old · 16m");
        assert!(rows[1].starts_with("Sessions") && !rows.iter().any(|r| r.contains("Run") || r.contains('↻')), "{rows:?}");
    }

    #[test]
    fn a_factory_at_rest_from_work_still_names_its_goals() {
        let page = FactoryPage { runs_total: 0, ..paint_app() };
        let rows = texts(&frame_rows(&facts(&page), 60, 14));
        assert_eq!(rows[1], "○ 3 goals · nothing in work");
    }

    const WEEKS: u64 = 10 * REST_AFTER_MS;

    /// The fixture's canvas from the middle, every session used `ago` ms before [`WEEKS`].
    fn used(ago: u64) -> (App, crossbeam_channel::Receiver<crate::protocol::ClientMsg>) {
        let (mut app, sent) = crate::undo::fixture::app(false);
        app.demo = false;
        app.doc.view.zoom = 1;
        app.visual.clock_ms = Some(WEEKS);
        for node in app.doc.nodes.iter_mut().filter(|n| n.kind == NodeKind::Session) {
            node.last_used_ms = Some(WEEKS - ago);
        }
        (app, sent)
    }

    fn rests(app: &App, group: &str) -> Option<u64> {
        app.resting(app.doc.group(group).unwrap(), WEEKS)
    }

    fn summary(id: &str) -> crate::protocol::SessionSummary {
        crate::protocol::SessionSummary { id: id.into(), live: true, ..Default::default() }
    }

    fn helper(finished_ms: Option<u64>) -> crate::protocol::AgentSummary {
        crate::protocol::AgentSummary { key: "k".into(), name: "helper".into(), description: String::new(), status: crate::protocol::AgentStatus::Finished, finished_ms }
    }

    fn drawn(app: &mut App) -> Vec<String> {
        let area = app.layout.canvas;
        crate::ui_canvas::canvas_model(app, area).boxes.into_iter().map(|b| b.id).collect()
    }

    #[test]
    fn a_group_rests_after_seven_days() {
        assert_eq!(rests(&used(REST_AFTER_MS - 1).0, "g"), None);
        let (mut app, _sent) = used(REST_AFTER_MS);
        assert_eq!((rests(&app, "g"), rests(&app, "g-in")), (Some(WEEKS - REST_AFTER_MS), Some(WEEKS - REST_AFTER_MS)));
        // A use in the group inside wakes the group around it, not the other way.
        app.doc.node_mut("c").unwrap().last_used_ms = Some(WEEKS - 5);
        assert_eq!((rests(&app, "g"), rests(&app, "g-in")), (None, None));
        app.doc.node_mut("c").unwrap().last_used_ms = Some(WEEKS - REST_AFTER_MS);
        app.doc.node_mut("o").unwrap().last_used_ms = Some(WEEKS - 5);
        assert!(rests(&app, "g").is_none() && rests(&app, "g-in").is_some());
        // A subagent that ended lately, a factory that did something, work, an open terminal.
        let (mut app, _sent) = used(REST_AFTER_MS);
        app.sessions.insert("p".into(), crate::protocol::SessionSummary { live: false, agents: vec![helper(Some(WEEKS - 5))], ..summary("p") });
        assert!(rests(&app, "g").is_none());
        let (mut app, _sent) = used(REST_AFTER_MS);
        let page = |last_activity_ms, runs_total| canvas_model::works::WorksPage { factories: vec![FactoryPage { last_activity_ms, runs_total, ..paint_app() }], ..Default::default() };
        for (page, asleep) in [(page(WEEKS - 5, 0), false), (page(5, 1), false), (page(5, 0), true)] {
            app.works.page = Some(page);
            assert_eq!(rests(&app, "g").is_some(), asleep);
        }
        let (mut app, _sent) = used(REST_AFTER_MS);
        app.terms.insert("p".into(), crate::protocol::TermInfo { id: "p".into(), alive: true, ..Default::default() });
        assert!(rests(&app, "g").is_none());
        // A demo never rests.
        let (mut app, _sent) = used(REST_AFTER_MS);
        app.demo = true;
        assert!(rests(&app, "g").is_none());
    }

    #[test]
    fn a_box_that_needs_you_wakes_the_view() {
        let (mut app, _sent) = used(REST_AFTER_MS);
        assert_eq!(drawn(&mut app), ["z"], "the quiet frame stands for the others");
        app.sessions.insert("o".into(), crate::protocol::SessionSummary { pending: 1, ..summary("o") });
        assert_eq!(drawn(&mut app), ["o", "z"], "in the next frame, without a click");
        let (x, y, ..) = app.node_screen(app.doc.node("o").unwrap());
        assert_eq!(app.canvas_hit(x as u16 + 1, y as u16), crate::app::CanvasHit::Node("o".into()));
        let cards = app.cards(WEEKS);
        assert_eq!((cards[0].group.as_str(), cards[0].kind), ("g", CardKind::Resting));
        assert_eq!(texts(&cards[0].rows), ["◆ 1 needs you · z resting · 3 boxes · unused 7d"]);
    }

    /// The boxes of a resting group are not drawn: its row says which failed or were interrupted.
    #[test]
    fn a_resting_group_says_what_failed() {
        let (mut app, _sent) = used(REST_AFTER_MS);
        app.terms.insert("p".into(), crate::protocol::TermInfo { id: "p".into(), alive: false, exit_code: Some(1), ..Default::default() });
        app.sessions.insert("o".into(), crate::protocol::SessionSummary { live: false, activity: crate::protocol::Activity::Working, ..summary("o") });
        assert_eq!(["p", "o"].map(|id| app.node_status(app.doc.node(id).unwrap())), [Status::Failed, Status::Interrupted]);
        let cards = app.cards(WEEKS);
        assert_eq!((cards[0].group.as_str(), cards[0].kind), ("g", CardKind::Resting));
        let row = cards[0].rows[0].text();
        assert!(row.contains("✗ 1 failed") && row.contains("↯ 1 interrupted") && row.contains("z resting"), "{row}");
    }

    #[test]
    fn unknown_and_elsewhere_are_not_quiet() {
        let words = [Status::Unknown, Status::External, Status::Idle].map(|s| (box_state(s).0, box_state(s).1));
        assert_eq!(words, [("?", "not known"), ("↗", "open elsewhere"), ("○", "quiet")]);
        let f = Facts { boxes: vec![boxed("a", Status::Unknown), boxed("b", Status::External)], ..Default::default() };
        let rows = texts(&tile_rows(&f, 60, 6)).join("\n");
        assert!(rows.contains("↗ 1 open elsewhere") && rows.contains("? 1 not known") && !rows.contains("nothing needs you"), "{rows}");
    }

    #[test]
    fn a_selected_box_shows_in_a_resting_group() {
        let (mut app, _sent) = used(REST_AFTER_MS);
        app.selection = vec!["p".into()];
        assert_eq!(drawn(&mut app), ["z", "p"]);
        app.doc.view.zoom = 2;
        assert_eq!(drawn(&mut app), ["z"], "a tile has no boxes");
        let cards = app.cards(WEEKS);
        let inner = cards.iter().find(|c| c.group == "g-in").unwrap();
        assert_eq!(inner.kind, CardKind::Tile);
        assert!(app.group_facts(app.doc.group("g-in").unwrap(), WEEKS).rest.is_none(), "facts alone do not say it");
        app.doc.view.zoom = 0;
        assert_eq!(drawn(&mut app).len(), 6, "near shows every box");
    }

    #[test]
    fn a_resting_tile_says_so_in_place_of_its_state() {
        let page = FactoryPage { runs_total: 0, ..paint_app() };
        let f = Facts { rest: Some("unused 12d".into()), boxes: vec![boxed("a", Status::Stopped)], ..facts(&page) };
        assert_eq!(texts(&tile_rows(&f, 40, 9)).last().unwrap(), "z resting · 1 box · unused 12d");
        assert!(!texts(&tile_rows(&f, 40, 9)).iter().any(|t| t.contains("running")));
    }

    #[test]
    fn a_group_without_recorded_use_does_not_rest() {
        let (mut app, _sent) = used(REST_AFTER_MS);
        for node in &mut app.doc.nodes {
            node.last_used_ms = None;
        }
        assert_eq!((rests(&app, "g"), rests(&app, "g-in")), (None, None));
    }

    #[test]
    fn a_clock_that_goes_back_is_no_rest() {
        let (mut app, _sent) = used(REST_AFTER_MS);
        app.doc.node_mut("o").unwrap().last_used_ms = Some(u64::MAX);
        assert_eq!(rests(&app, "g"), None);
        assert_eq!(app.resting(app.doc.group("g-in").unwrap(), 0), None);
    }

    #[test]
    fn the_shelf_counts_old_work_only() {
        let (mut app, _sent) = used(0);
        app.works.page = Some(canvas_model::works::WorksPage { factories: vec![busy()], ..Default::default() });
        let mut facts = |finished: Option<u64>| {
            app.sessions.insert("p".into(), crate::protocol::SessionSummary { live: false, agents: vec![helper(finished)], ..summary("p") });
            let facts = app.group_facts(app.doc.group("g").unwrap(), WEEKS);
            (facts.shelf, facts.boxes.iter().any(|b| b.id == "p:helper"))
        };
        assert_eq!(facts(Some(WEEKS - SHELF_AFTER_MS)), (Shelf { runs: 38, agents: 1 }, false));
        assert_eq!(facts(Some(5)), (Shelf { runs: 38, agents: 1 }, false));
        for row in [Some(WEEKS - SHELF_AFTER_MS + 1), Some(WEEKS + 5), None] {
            assert_eq!(facts(row), (Shelf { runs: 38, agents: 0 }, true), "{row:?}");
        }
    }

    #[test]
    fn rest_and_shelf_do_not_touch_the_document() {
        for gpu in [false, true] {
            let (mut app, sent) = used(REST_AFTER_MS);
            if gpu {
                app.render_mode = crate::view::RenderMode::Gpu;
            }
            while sent.try_recv().is_ok() {}
            for (zoom, scale) in [(0, 1.0), (1, 0.5), (2, 0.25)] {
                (app.doc.view.zoom, app.view_scale) = (zoom, scale);
                let before = serde_json::to_string(&app.doc).unwrap();
                for _ in 0..10 {
                    drawn(&mut app);
                }
                assert_eq!(serde_json::to_string(&app.doc).unwrap(), before);
            }
            assert!(sent.try_recv().is_err(), "nothing is sent");
        }
    }

    #[test]
    fn a_group_knows_its_own_boxes_and_its_page() {
        let (mut app, _sent) = crate::undo::fixture::app(false);
        let group = app.doc.group("g").unwrap().clone();
        let ids = |app: &App| app.group_facts(&group, 0).boxes.iter().map(|b| b.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&app), ["p", "p:helper", "o"], "not those of the group in it");
        assert!(app.group_facts(&group, 0).page.is_none());
        // (A demo's page stands still at its own time.)
        app.works = Default::default();
        app.works.page = Some(canvas_model::works::WorksPage { sent_ms: 7, factories: vec![paint_app()], ..Default::default() });
        let facts = app.group_facts(&group, 0);
        assert_eq!((facts.page.map(|p| p.name.as_str()), facts.now), (Some("Paint app"), 7));
    }
}
