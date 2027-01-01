//! The calm view of a factory as text: what the page, the daily brief and
//! `atelier factory preview` say. Pure, so all three say the same.
//!
//! Two rules decide every word here: something that went wrong is always
//! said (with nothing wrong: "nothing"), and a status that is old, late or
//! not known is never told as the state of now.

use canvas_common::paths::format_age;

use super::{DoneState, FactoryPage, FindingLevel, Fresh, LinkState, LoopView, NeedKind, NeedView, NoteState, NoteView, PageSource, ReadyView, RunState, Stake, WrongView};
use crate::reports::clean_line;

/// Most lines of a list on the calm view.
pub const LINES: usize = 3;
/// Most open rounds on it.
const ROUNDS: usize = 2;
/// Longest text of a line (characters).
const LINE: usize = 400;

/// How new what the page says is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    Fresh,
    /// The factory's own status is old: written `since_ms` ago.
    Old { since_ms: u64 },
    /// The Keeper gave no sign of life for `since_ms`.
    Late { since_ms: u64 },
    /// Nothing says how new it is.
    Unknown,
}

/// "6 minutes", "1 hour".
fn long_age(ms: u64) -> String {
    let (n, unit) = match ms / 1000 {
        s @ 0..=59 => (s, "second"),
        s @ 60..=3599 => (s / 60, "minute"),
        s @ 3600..=86_399 => (s / 3600, "hour"),
        s => (s / 86_400, "day"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// How new `page` is at `now` (the service's clock).
pub fn news(page: &FactoryPage, now: u64) -> News {
    match page.fresh {
        Fresh::Live => {}
        Fresh::Unknown => return News::Unknown,
        Fresh::At { ms: 0, .. } if now > 0 && page.source == PageSource::Watched => return News::Unknown,
        // A file from the future says nothing about now (a minute of drift is fine).
        Fresh::At { ms, .. } if ms > now.saturating_add(super::keeper::watched::AHEAD_MS) => return News::Unknown,
        Fresh::At { ms, old_after_ms } if now.saturating_sub(ms) > old_after_ms => return News::Old { since_ms: now.saturating_sub(ms) },
        Fresh::At { .. } => {}
    }
    // Only the Keeper's own factories need it alive.
    if page.source == PageSource::Engine
        && let Some(keeper) = page.health.links.iter().find(|l| l.name == "keeper")
    {
        let silent = now.saturating_sub(keeper.seen_ms);
        let late = keeper.old_after_ms > 0 && silent > keeper.old_after_ms;
        if late || !matches!(keeper.state, LinkState::Ok | LinkState::Late) {
            // Off, or a word of a newer version: nothing says that the page is of now.
            let known = keeper.seen_ms > 0 && keeper.state != LinkState::Unknown || late && keeper.seen_ms > 0;
            return if known { News::Late { since_ms: silent } } else { News::Unknown };
        }
    }
    News::Fresh
}

impl RunState {
    /// Its mark: one cell, never only a colour.
    pub fn glyph(self) -> &'static str {
        match self {
            RunState::Running => "▶",
            RunState::Idle => "○",
            RunState::Paused => "Ⅱ",
            RunState::Held => "⋯",
            RunState::Stopped => "■",
            RunState::Failed => "!",
            RunState::Unknown => "?",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            RunState::Running => "Running",
            RunState::Idle => "Idle",
            RunState::Paused => "Paused",
            RunState::Held => "Held",
            RunState::Stopped => "Stopped",
            RunState::Failed => "Failed",
            RunState::Unknown => "Unknown",
        }
    }
}

impl NoteState {
    pub fn glyph(self) -> &'static str {
        match self {
            NoteState::Received => "·",
            NoteState::Question => "◆",
            NoteState::InWork => "◐",
            NoteState::Ready => "▷",
            NoteState::Accepted => "✓",
            NoteState::NotRight => "✗",
            NoteState::Unknown => "?",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            NoteState::Received => "received",
            NoteState::Question => "question",
            NoteState::InWork => "in work",
            NoteState::Ready => "ready to try",
            NoteState::Accepted => "accepted",
            NoteState::NotRight => "not right",
            NoteState::Unknown => "unknown",
        }
    }
}

impl NeedKind {
    /// What the person does with it, in capitals before its title.
    pub fn word(self) -> &'static str {
        match self {
            NeedKind::Decide => "DECIDE",
            NeedKind::Approve => "APPROVE",
            NeedKind::Do => "DO",
            NeedKind::Proposal => "IDEA",
            NeedKind::Review => "REVIEW",
            NeedKind::Message => "MESSAGE",
            NeedKind::Loop => "LOOP",
            NeedKind::Standing => "ALLOW",
            NeedKind::Unknown => "LOOK",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            NeedKind::Decide | NeedKind::Approve | NeedKind::Do | NeedKind::Standing => "◆",
            NeedKind::Proposal => "◇",
            NeedKind::Review => "▷",
            NeedKind::Message => "◎",
            NeedKind::Loop => "✗",
            NeedKind::Unknown => "?",
        }
    }
}

impl Stake {
    /// What is at stake, for a person.
    pub fn word(self) -> &'static str {
        match self {
            Stake::Money => "money",
            Stake::Publish => "publishing",
            Stake::Delete => "deletion",
            Stake::Rights => "rights",
            Stake::Rules => "the rules",
            Stake::Outside => "something outside its folder",
            Stake::Unknown => "not known",
        }
    }
}

/// Starts of words that say: this costs money, takes something away or
/// makes it public. An extra: they only make an ask more serious.
const GRAVE: [&str; 24] = [
    "buy", "purchas", "pay", "paid", "money", "cost", "price", "credit", "subscri", "euro", "dollar", "delet", "remov", "eras", "wipe", "discard", "overwrit", "purg", "publish", "releas", "deploy", "upload", "submit", "merge",
];

impl FactoryPage {
    /// An open question, also one that is a line of a list.
    pub fn need(&self, id: &str) -> Option<&NeedView> {
        self.needs.iter().flat_map(|n| std::iter::once(n).chain(&n.lines)).find(|n| n.id == id)
    }

    /// The list that has this question as a line.
    pub fn list_of(&self, id: &str) -> Option<&NeedView> {
        self.needs.iter().find(|n| n.lines.iter().any(|line| line.id == id))
    }
}

impl NeedView {
    /// A choice that a person may give at a glance. One with anything at
    /// stake (`stakes`, set by the engine), an approval, one with a
    /// difference or with no way back is read first; so is one whose words
    /// speak of money, deletion or publishing: in doubt it is not simple.
    pub fn simple(&self) -> bool {
        let grave = |text: &str| {
            let text = text.to_lowercase();
            text.contains(['€', '$', '£']) || text.split(|c: char| !c.is_alphanumeric()).any(|w| GRAVE.iter().any(|g| w.starts_with(g)))
        };
        self.stakes.is_empty() && matches!(self.kind, NeedKind::Decide | NeedKind::Do) && self.undo && self.difference.is_empty() && ![&self.title, &self.reason, &self.no_answer].into_iter().chain(&self.choices).any(|t| grave(t))
    }
}

/// The mark of a line of a goal's "done when".
pub fn done_glyph(state: DoneState) -> &'static str {
    match state {
        DoneState::Proven => "✓",
        DoneState::Partly => "◐",
        DoneState::Open => "○",
        _ => "?",
    }
}

/// What still starts in a [`pause`].
pub const STILL_STARTS: &str = "Your own work and live work still start.";

/// New work waits for the even use of a budget, or because the person chose
/// it: that is the plan, not trouble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pause {
    /// "Waits for the even use of the week, and goes on at about 04:15."
    pub line: String,
    /// About when it goes on (0: not known).
    pub until_ms: u64,
}

/// Something works, so a pause is only about new work.
fn works(page: &FactoryPage) -> bool {
    page.state == RunState::Running || !page.runs.is_empty()
}

pub fn pause(page: &FactoryPage) -> Option<Pause> {
    if page.emergency || !matches!(page.state, RunState::Idle | RunState::Running) {
        return None;
    }
    let budget = page.health.budgets.iter().find(|b| b.rests)?;
    let agent = clean_line(&budget.agent, 40);
    let who = match (page.health.budgets.len() > 1, works(page)) {
        (false, false) => "Waits".to_owned(),
        (false, true) => "New work waits".to_owned(),
        (true, false) => format!("{agent} waits"),
        (true, true) => format!("New work of {agent} waits"),
    };
    let why = clean_line(&budget.reason, 300);
    let line = match why.strip_prefix("it waits") {
        Some(rest) => format!("{who}{rest}."),
        None => format!("{who}: {why}."),
    };
    Some(Pause { line, until_ms: budget.until_ms })
}

/// The pause in full when what is said already does not tell it.
pub fn untold(page: &FactoryPage, headline: &str, sub: &str) -> Option<String> {
    let line = pause(page)?.line;
    (headline != line && !sub.starts_with(&line)).then(|| format!("{line} {STILL_STARTS}"))
}

/// The mark and the word of the factory's state.
pub fn state(page: &FactoryPage) -> (&'static str, &'static str) {
    if !works(page) && pause(page).is_some() { ("⋯", "Waits") } else { (page.state.glyph(), page.state.word()) }
}

/// How late a loop is at `now`: counted here, so the page does not change
/// with every second that a loop is late.
pub fn late_ms(l: &LoopView, now: u64) -> u64 {
    let due = if l.next_ms > 0 { now.saturating_sub(l.next_ms.saturating_add(l.grace_ms)) } else { 0 };
    due.max(l.late_ms)
}

/// The factory's word for a round.
pub fn round_label(page: &FactoryPage) -> String {
    Some(clean_line(&page.round_label, 40)).filter(|l| !l.is_empty()).unwrap_or_else(|| "Feedback round".into())
}

/// The calm view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Calm {
    /// The one sentence about now.
    pub headline: String,
    /// What else is true (may be empty).
    pub sub: String,
    pub rounds: Vec<CalmRound>,
    /// Finished work outside a round.
    pub ready: Vec<ReadyView>,
    pub ready_more: u32,
    pub needs: Vec<NeedView>,
    pub needs_more: u32,
    pub wrong: Vec<WrongView>,
    pub wrong_more: u32,
    /// What could not be read: the list of what went wrong may be short.
    pub gaps: Vec<String>,
    /// What needs the person is not fully known.
    pub needs_unknown: bool,
    pub handled: String,
    pub goals: String,
}

/// An open round on the calm view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CalmRound {
    pub id: String,
    /// "Feedback round: Monday".
    pub title: String,
    pub ready: Vec<NoteView>,
    pub ready_more: u32,
    /// The other notes: "◐ 3 in work · ◆ 1 question".
    pub counts: String,
    pub total: u32,
}

/// Everything that went wrong, as sent: a broken factory file first.
pub fn went_wrong(page: &FactoryPage) -> Vec<WrongView> {
    let file = page.findings.iter().filter(|f| f.level == FindingLevel::Error).map(|f| WrongView {
        id: format!("file:{}", f.line),
        text: format!("factory.yaml line {}: {} The last good version is active.", f.line, clean_line(&f.text, 200)),
        ..WrongView::default()
    });
    file.chain(page.wrong.iter().cloned()).collect()
}

/// `total` of a list that the service may have cut.
fn total(sent: usize, total: u32) -> u32 {
    total.max(sent as u32)
}

fn things(n: u32) -> String {
    if n == 1 { "One thing".into() } else { format!("{n} things") }
}

pub fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// What the calm view says about `page` at `now` (the service's clock).
pub fn calm(page: &FactoryPage, now: u64) -> Calm {
    let label = round_label(page);
    let mut open: Vec<_> = page.rounds.iter().collect();
    open.sort_by_key(|r| std::cmp::Reverse(r.started_ms));
    open.truncate(ROUNDS);
    let rounds: Vec<CalmRound> = open
        .into_iter()
        .map(|round| {
            let of = |state: NoteState| round.notes.iter().filter(|n| n.state == state).count() as u32;
            let mut counts: Vec<String> = [NoteState::InWork, NoteState::Question, NoteState::Received, NoteState::NotRight, NoteState::Accepted, NoteState::Unknown]
                .into_iter()
                .filter(|s| of(*s) > 0)
                .map(|s| format!("{} {} {}", s.glyph(), of(s), s.word()))
                .collect();
            let unsent = total(round.notes.len(), round.total) - round.notes.len() as u32;
            if unsent > 0 {
                counts.push(format!("and {unsent} more"));
            }
            let title = clean_line(&round.title, 80);
            CalmRound {
                id: round.id.clone(),
                title: if title.is_empty() { label.clone() } else { format!("{label}: {title}") },
                ready: round.notes.iter().filter(|n| n.state == NoteState::Ready).take(LINES).cloned().collect(),
                ready_more: of(NoteState::Ready).saturating_sub(LINES as u32),
                counts: counts.join(" · "),
                total: total(round.notes.len(), round.total),
            }
        })
        .collect();
    let notes: u32 = rounds.iter().map(|r| r.ready.len() as u32 + r.ready_more).sum();
    let results = total(page.ready.len(), page.ready_total);
    let needs = total(page.needs.len(), page.needs_total);
    let wrongs = went_wrong(page);
    let wrong = total(page.wrong.len(), page.wrong_total).saturating_add(wrongs.len().saturating_sub(page.wrong.len()) as u32);

    let working = works(page);
    let pause = pause(page);
    // Cases 4 to 6 of the headline; the first is its text, the next is the second line.
    let mut facts = Vec::new();
    if notes > 0 {
        facts.push(if notes == 1 { "One of your notes is ready to try.".to_owned() } else { format!("{notes} of your notes are ready to try.") });
    } else if results > 0 {
        facts.push(if results == 1 { "One result is ready for you.".to_owned() } else { format!("{results} results are ready for you.") });
    }
    if needs > 0 {
        facts.push(if needs == 1 { "One thing needs you.".to_owned() } else { format!("{needs} things need you.") });
    }
    if wrong > 0 {
        let went = if wrong == 1 { "one thing went wrong.".to_owned() } else { format!("{wrong} things went wrong.") };
        facts.push(if working { format!("Working, but {went}") } else { capital(&went) });
    }
    let news = news(page, now);
    let fixed = match news {
        News::Old { since_ms } => Some(format!("? Status is old. The last news is {} old.", format_age(0, since_ms))),
        News::Late { since_ms } => Some(format!("! The factory has not answered for {}.", long_age(since_ms))),
        News::Unknown => Some("? The age of this status is not known.".to_owned()),
        News::Fresh if page.emergency => Some("! The emergency stop is on.".to_owned()),
        News::Fresh => match page.state {
            RunState::Failed => Some("! The factory failed.".to_owned()),
            RunState::Stopped => Some("The factory is stopped.".to_owned()),
            RunState::Paused => Some("The factory is paused.".to_owned()),
            RunState::Unknown => Some("? The state of the factory is not known.".to_owned()),
            _ if page.todos_unknown => Some("? The todo book cannot be read. What needs you is not fully known.".to_owned()),
            _ if page.needs_unknown => Some("? What needs you is not fully known.".to_owned()),
            _ => None,
        },
    };
    let mut facts = facts.into_iter();
    let summary = clean_line(&page.summary, 200);
    let headline = fixed.or_else(|| facts.next()).unwrap_or_else(|| {
        if let Some(pause) = pause.as_ref().filter(|_| !working) {
            pause.line.clone()
        } else if let Some(stage) = page.stages.iter().find(|s| s.full) {
            format!("Working, but {} is full.", clean_line(&stage.name, 40))
        } else if page.state == RunState::Held {
            "New work waits.".into()
        } else if working {
            "Working. Nothing needs you.".into()
        } else if page.waits_total > 0 || !page.waits.is_empty() {
            "Nothing runs, and work waits.".into()
        } else {
            "Nothing to do. Nothing needs you.".into()
        }
    });
    // An old count is not a fact of now.
    let sub = match news {
        News::Fresh => facts.next().unwrap_or(match page.gaps.first() {
            _ if page.todos_unknown => String::new(),
            Some(gap) if page.needs_unknown => clean_line(gap, 200),
            _ => match &pause {
                Some(pause) if pause.line == headline => STILL_STARTS.into(),
                Some(pause) => format!("{} {STILL_STARTS}", pause.line),
                None => summary,
            },
        }),
        _ => String::new(),
    };

    let handled_total = total(page.handled.len(), page.handled_total);
    let no_proof = page.handled.iter().filter(|h| h.proof.trim().is_empty()).count();
    let handled = match handled_total {
        0 => "nothing".to_owned(),
        n => {
            let proof = if no_proof > 0 {
                format!(", {no_proof} with no proof")
            } else if page.handled.len() as u32 == n {
                if n == 1 { ", with a proof".into() } else { ", each with a proof".into() }
            } else {
                String::new()
            };
            format!("{}{proof}", things(n))
        }
    };
    let rest = page.goals.iter().filter(|g| g.rests).count();
    let move_ = page.goals.len() - rest;
    let goals = match (move_, rest) {
        (0, 0) if page.todos_unknown => "not known.".to_owned(),
        (0, 0) => "No goal is written yet.".to_owned(),
        (m, 0) => format!("{m} move{}.", if m == 1 { "s" } else { "" }),
        (0, r) => format!("{r} rest{}.", if r == 1 { "s" } else { "" }),
        (m, r) => format!("{m} move{}, {r} rest{}.", if m == 1 { "s" } else { "" }, if r == 1 { "s" } else { "" }),
    };
    Calm {
        headline,
        sub,
        rounds,
        ready: page.ready.iter().take(LINES).cloned().collect(),
        ready_more: results.saturating_sub(page.ready.len().min(LINES) as u32),
        needs: page.needs.iter().take(LINES).cloned().collect(),
        needs_more: needs - page.needs.len().min(LINES) as u32,
        wrong_more: wrong - wrongs.len().min(LINES) as u32,
        wrong: wrongs.into_iter().take(LINES).collect(),
        gaps: page.gaps.iter().map(|g| clean_line(g, 200)).collect(),
        needs_unknown: page.todos_unknown || page.needs_unknown,
        handled,
        goals,
    }
}

/// How much of each part the brief says.
#[derive(Clone, Copy)]
struct Cut {
    goals: bool,
    handled: bool,
    ready: usize,
    needs: usize,
    wrong: usize,
    /// Words of a line.
    line: usize,
}

fn words(text: &str, most: usize) -> String {
    let text = clean_line(text, LINE);
    let all: Vec<&str> = text.split(' ').collect();
    if all.len() <= most { text } else { format!("{}…", all[..most].join(" ")) }
}

fn brief(page: &FactoryPage, calm: &Calm, news: News, cut: Cut) -> String {
    let mut out = vec![format!("**{}**", calm.headline)];
    if !calm.sub.is_empty() {
        out.push(words(&calm.sub, cut.line));
    }
    if news == News::Fresh
        && let Some(line) = untold(page, &calm.headline, &calm.sub)
    {
        out.push(line);
    }
    match news {
        News::Fresh => {}
        News::Old { since_ms } | News::Late { since_ms } => out.push(format!("What follows is from {} ago.", format_age(0, since_ms))),
        News::Unknown => out.push("What follows can be old.".into()),
    }
    // A list: at most `most` lines, and how many are left out.
    let mut list = |heading: &str, lines: Vec<String>, total: u32, most: usize, tail: &str, none: &str| {
        let mut part = vec![format!("## {heading}")];
        let shown = lines.len().min(most);
        part.extend(lines.iter().take(shown).map(|l| format!("- {}", words(l, cut.line))));
        let more = total - shown as u32;
        if total == 0 && tail.is_empty() {
            part.push(none.into());
        } else if more > 0 {
            part.push(format!("and {more} more"));
        }
        if !tail.is_empty() {
            part.push(tail.to_owned());
        }
        out.push(part.join("\n"));
    };
    for round in &calm.rounds {
        let lines: Vec<String> = round.ready.iter().map(|n| format!("▷ {} (ready to try)", n.words)).collect();
        let total = round.ready.len() as u32 + round.ready_more;
        list(&round.title, lines, total, cut.ready, if round.counts.is_empty() && total == 0 { "no notes yet" } else { &round.counts }, "nothing");
    }
    if !calm.ready.is_empty() {
        list("Ready for you", calm.ready.iter().map(|r| format!("▷ {}", r.title)).collect(), calm.ready.len() as u32 + calm.ready_more, cut.ready, "", "nothing");
    }
    let needs = calm.needs.iter().map(|n| {
        let choices: Vec<String> = n.choices.iter().enumerate().map(|(i, c)| format!("{} {}", i + 1, clean_line(c, 60))).collect();
        if choices.is_empty() { n.title.clone() } else { format!("{} [{}]", n.title, choices.join(" / ")) }
    });
    let total = calm.needs.len() as u32 + calm.needs_more;
    let most = if total > 5 { cut.needs.min(1) } else { cut.needs };
    list("Needs you", needs.collect(), total, most, "", if calm.needs_unknown { "not known" } else { "nothing" });
    // What could not be read is said at every length.
    let unread = match calm.gaps.len() {
        0 => String::new(),
        1 => format!("? {}", calm.gaps[0]),
        n => format!("? {n} parts are not known."),
    };
    let wrong = calm.wrong.iter().map(|w| if w.right.is_empty() { w.text.clone() } else { format!("{} ({})", w.text, w.right) });
    list("Went wrong", wrong.collect(), calm.wrong.len() as u32 + calm.wrong_more, cut.wrong, &unread, "nothing");
    if cut.handled {
        out.push(format!("## Handled without you\n{}", calm.handled));
    }
    if cut.goals {
        let moving: Vec<String> = page.goals.iter().filter(|g| !g.rests).take(LINES).map(|g| clean_line(&g.title, 60)).collect();
        let named = if moving.is_empty() { String::new() } else { format!(" At work: {}.", moving.join(", ")) };
        out.push(format!("## Goals\n{}{named}", calm.goals));
    }
    out.join("\n\n") + "\n"
}

/// The calm view as Markdown of at most `words` words: the daily brief. It
/// cuts goals first, then what was handled, then lines of the lists; a list
/// that is cut says how many lines are missing, "Went wrong" always stays.
pub fn brief_markdown(page: &FactoryPage, now: u64, words: u32) -> String {
    let calm = calm(page, now);
    let news = news(page, now);
    let all = Cut { goals: true, handled: true, ready: LINES, needs: LINES, wrong: LINES, line: 40 };
    let short = Cut { goals: false, handled: false, line: 16, ..all };
    let steps = [
        all,
        Cut { line: 24, ..all },
        Cut { goals: false, line: 24, ..all },
        Cut { goals: false, handled: false, line: 24, ..all },
        short,
        Cut { ready: 1, ..short },
        Cut { ready: 1, needs: 2, line: 10, ..short },
        Cut { ready: 0, needs: 1, wrong: 2, line: 10, ..short },
        Cut { ready: 0, needs: 1, wrong: 1, line: 6, ..short },
    ];
    for cut in steps {
        let text = brief(page, &calm, news, cut);
        if text.split_whitespace().count() <= words as usize {
            return text;
        }
    }
    // A long round name or gap can exceed even the shortest template. Reserve
    // the bad news first, including what we could not read, then the headline.
    let mut wrong = String::from("## Went wrong\n");
    if let Some(first) = calm.wrong.first() {
        wrong.push_str(&format!("- {}\n", self::words(&first.text, 4)));
    }
    let more = calm.wrong_more.saturating_add(calm.wrong.len().saturating_sub(1) as u32);
    if more > 0 { wrong.push_str(&format!("and {more} more\n")); }
    if !calm.gaps.is_empty() || calm.needs_unknown || news != News::Fresh {
        wrong.push_str("? Information incomplete.\n");
    } else if calm.wrong.is_empty() && more == 0 {
        wrong.push_str("nothing\n");
    }
    let remaining = (words as usize).saturating_sub(wrong.split_whitespace().count());
    if remaining == 0 { return wrong; }
    format!("**{}**\n\n{wrong}", self::words(&calm.headline, remaining))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::{GoalView, HandledView, LinkView, RoundView, StageView};

    fn page() -> FactoryPage {
        FactoryPage { id: "k".into(), name: "Paint app".into(), source: PageSource::Engine, state: RunState::Idle, ..Default::default() }
    }

    fn note(n: usize, state: NoteState) -> NoteView {
        NoteView { id: format!("n{n}"), words: format!("Note {n}"), state, ..Default::default() }
    }

    fn round(id: &str, started_ms: u64, ready: usize) -> RoundView {
        RoundView { id: id.into(), title: id.into(), started_ms, notes: (0..ready).map(|n| note(n, NoteState::Ready)).collect(), ..Default::default() }
    }

    fn needs(n: usize) -> Vec<NeedView> {
        (0..n).map(|i| NeedView { id: format!("a{i}"), title: format!("Question {i}"), kind: NeedKind::Decide, ..Default::default() }).collect()
    }

    fn wrongs(n: usize) -> Vec<WrongView> {
        (0..n).map(|i| WrongView { id: format!("w{i}"), text: format!("Problem {i}"), ..Default::default() }).collect()
    }

    #[test]
    fn the_headline_takes_the_first_true_case() {
        let head = |change: &dyn Fn(&mut FactoryPage)| {
            // Everything that is lower in the list is true too.
            let mut p = FactoryPage { stages: vec![StageView { name: "Check".into(), full: true, ..Default::default() }], state: RunState::Running, ..page() };
            change(&mut p);
            let calm = calm(&p, 10_000_000);
            (calm.headline, calm.sub)
        };
        let busy = |p: &mut FactoryPage| {
            p.rounds = vec![round("Monday", 1, 3)];
            p.needs = needs(2);
            p.wrong = wrongs(2);
        };
        let of = |headline: &str, sub: &str| (headline.to_owned(), sub.to_owned());
        assert_eq!(head(&|p| { busy(p); p.fresh = Fresh::At { ms: 7_180_000, old_after_ms: 900_000 }; }), of("? Status is old. The last news is 47m old.", ""));
        assert_eq!(head(&|p| { busy(p); p.health.links = vec![LinkView { name: "keeper".into(), seen_ms: 9_640_000, old_after_ms: 120_000, ..Default::default() }]; }), of("! The factory has not answered for 6 minutes.", ""));
        assert_eq!(head(&|p| { busy(p); p.fresh = Fresh::At { ms: 99_000_000, old_after_ms: 900_000 }; }), of("? The age of this status is not known.", ""));
        let ready = "3 of your notes are ready to try.";
        assert_eq!(head(&|p| { busy(p); p.emergency = true; }), of("! The emergency stop is on.", ready));
        assert_eq!(head(&|p| { busy(p); p.state = RunState::Failed; }), of("! The factory failed.", ready));
        assert_eq!(head(&|p| { busy(p); p.state = RunState::Stopped; }).0, "The factory is stopped.");
        assert_eq!(head(&|p| { busy(p); p.state = RunState::Paused; }).0, "The factory is paused.");
        assert_eq!(head(&|p| { busy(p); p.state = RunState::Unknown; }).0, "? The state of the factory is not known.");
        assert_eq!(head(&|p| busy(p)), of(ready, "2 things need you."));
        assert_eq!(head(&|p| p.ready = vec![ReadyView::default(); 2]), of("2 results are ready for you.", ""));
        assert_eq!(head(&|p| p.needs = needs(1)), of("One thing needs you.", ""));
        assert_eq!(head(&|p| { p.needs = needs(4); p.wrong = wrongs(1); }), of("4 things need you.", "Working, but one thing went wrong."));
        assert_eq!(head(&|p| p.wrong = wrongs(2)).0, "Working, but 2 things went wrong.");
        assert_eq!(head(&|p| { p.wrong = wrongs(2); p.state = RunState::Idle; }).0, "2 things went wrong.");
        assert_eq!(head(&|p| p.summary = "It builds.".into()), of("Working, but Check is full.", "It builds."));
        assert_eq!(head(&|p| p.stages.clear()).0, "Working. Nothing needs you.");
        assert_eq!(head(&|p| { p.stages.clear(); p.state = RunState::Held; }).0, "New work waits.");
        assert_eq!(head(&|p| { p.stages.clear(); p.state = RunState::Idle; }).0, "Nothing to do. Nothing needs you.");
    }

    #[test]
    fn a_keeper_that_is_off_or_not_known_is_not_of_now() {
        let with = |state: LinkState, seen_ms: u64| {
            let link = LinkView { name: "keeper".into(), state, seen_ms, old_after_ms: 120_000, ..Default::default() };
            news(&FactoryPage { health: crate::works::HealthView { links: vec![link], ..Default::default() }, ..page() }, 1_000_000)
        };
        assert_eq!(with(LinkState::Ok, 990_000), News::Fresh);
        assert_eq!(with(LinkState::Late, 990_000), News::Fresh, "late, but within its time");
        assert_eq!(with(LinkState::Off, 990_000), News::Late { since_ms: 10_000 });
        assert_eq!(with(LinkState::Unknown, 990_000), News::Unknown);
        assert_eq!(with(LinkState::Bad, 0), News::Unknown, "never seen: no age is told");
        assert_eq!(with(LinkState::Ok, 0), News::Unknown);
    }

    #[test]
    fn what_was_not_read_is_never_nothing() {
        let p = FactoryPage { todos_unknown: true, gaps: vec!["The todo book cannot be read.".into()], summary: "All requests are done.".into(), ..page() };
        let c = calm(&p, 0);
        assert_eq!((c.headline.as_str(), c.sub.as_str(), c.goals.as_str()), ("? The todo book cannot be read. What needs you is not fully known.", "", "not known."));
        let text = brief_markdown(&p, 0, 150);
        assert!(text.contains("## Needs you\nnot known") && text.contains("## Went wrong\n? The todo book cannot be read."), "{text}");
        // Questions that cannot be read are not "nothing" either.
        let asks = FactoryPage { needs_unknown: true, gaps: vec!["The questions cannot be read: bad JSON".into()], summary: "All requests are done.".into(), ..page() };
        let c = calm(&asks, 0);
        assert_eq!((c.headline.as_str(), c.sub.as_str(), c.needs_unknown), ("? What needs you is not fully known.", "The questions cannot be read: bad JSON", true));
        assert!(brief_markdown(&asks, 0, 150).contains("## Needs you\nnot known"));
        // What is known to be wrong is still said.
        let c = calm(&FactoryPage { wrong: wrongs(1), ..p }, 0);
        assert_eq!((c.wrong.len(), c.gaps.len(), c.sub.as_str()), (1, 1, "One thing went wrong."));
    }

    #[test]
    fn work_that_waits_is_not_nothing_to_do() {
        let quiet = FactoryPage { state: RunState::Idle, stages: Vec::new(), runs: Vec::new(), ..page() };
        let waits = FactoryPage { waits_total: 2, summary: "2 pieces of work wait. The first: it is on hold.".into(), ..quiet.clone() };
        let c = calm(&waits, 0);
        assert_eq!((c.headline.as_str(), c.sub.as_str()), ("Nothing runs, and work waits.", "2 pieces of work wait. The first: it is on hold."));
        // The reason is the factory's own, never a guess.
        let held = calm(&FactoryPage { state: RunState::Held, summary: "Nobody approved this factory yet.".into(), ..quiet }, 0);
        assert_eq!((held.headline.as_str(), held.sub.as_str()), ("New work waits.", "Nobody approved this factory yet."));
    }

    #[test]
    fn a_planned_pause_is_a_wait_and_never_trouble() {
        let budget = crate::works::BudgetView { agent: "claude".into(), rests: true, until_ms: 9, reason: "it waits for the even use of the week, and goes on at about 04:15".into(), ..Default::default() };
        let quiet = FactoryPage { state: RunState::Idle, stages: Vec::new(), runs: Vec::new(), waits_total: 2, health: crate::works::HealthView { budgets: vec![budget.clone()], ..Default::default() }, ..page() };
        let head = |p: &FactoryPage| {
            let c = calm(p, 0);
            (c.headline, c.sub)
        };
        let line = "Waits for the even use of the week, and goes on at about 04:15.";
        assert_eq!((head(&quiet), state(&quiet)), ((line.into(), STILL_STARTS.into()), ("⋯", "Waits")));
        let text = brief_markdown(&quiet, 0, 150);
        assert!(text.contains(line) && text.contains(STILL_STARTS) && !text.contains("Nothing runs"), "{text}");
        // What needs the person comes first, and the pause is still said.
        assert_eq!(head(&FactoryPage { needs: needs(1), ..quiet.clone() }), ("One thing needs you.".into(), format!("{line} {STILL_STARTS}")));
        let both = FactoryPage { needs: needs(1), ready: vec![ReadyView::default()], ..quiet.clone() };
        assert!(brief_markdown(&both, 0, 150).contains(&format!("{line} {STILL_STARTS}")), "two facts before it do not hide it");
        // The person's own work runs.
        let own = FactoryPage { state: RunState::Running, ..quiet.clone() };
        assert_eq!((head(&own), state(&own).1), (("Working. Nothing needs you.".into(), format!("New work w{} {STILL_STARTS}", &line[1..])), "Running"));
        // Of two programs, it says which one.
        let mut two = quiet.clone();
        two.health.budgets.insert(0, crate::works::BudgetView { agent: "opencode".into(), ..Default::default() });
        assert_eq!(head(&two).0, format!("claude w{}", &line[1..]));
        // Chosen by the person.
        let mut chosen = quiet.clone();
        chosen.health.budgets[0].reason = "you chose the slow mode, which has no places".into();
        assert_eq!(head(&chosen).0, "Waits: you chose the slow mode, which has no places.");
        // Trouble and a person's stop stay what they are; an old page says no plan.
        for p in [FactoryPage { state: RunState::Held, ..quiet.clone() }, FactoryPage { state: RunState::Paused, ..quiet.clone() }, FactoryPage { emergency: true, ..quiet.clone() }] {
            assert_eq!(pause(&p), None);
        }
        let old = calm(&FactoryPage { fresh: Fresh::At { ms: 0, old_after_ms: 900_000 }, ..quiet }, 900_001);
        assert!(old.headline.starts_with("? Status is old") && old.sub.is_empty(), "{old:?}");
    }

    #[test]
    fn old_status_never_counts_ready_work() {
        let p = FactoryPage { fresh: Fresh::At { ms: 0, old_after_ms: 900_000 }, rounds: vec![round("Monday", 1, 3)], ..page() };
        assert_eq!(calm(&p, 900_001).headline, "? Status is old. The last news is 15m old.");
        assert_eq!(calm(&p, 900_000).headline, "3 of your notes are ready to try.");
    }

    #[test]
    fn a_busy_brief_names_only_the_first_decision() {
        let p = FactoryPage { needs: needs(6), ..page() };
        let text = brief_markdown(&p, 0, 300);
        assert!(text.contains("Question 0") && !text.contains("Question 1") && text.contains("and 5 more"), "{text}");
    }

    #[test]
    fn lists_stop_at_three_and_say_how_many_more() {
        let p = FactoryPage { needs: needs(5), wrong: wrongs(4), wrong_total: 80, rounds: vec![round("Monday", 1, 7)], ..page() };
        let c = calm(&p, 0);
        assert_eq!((c.needs.len(), c.needs_more, c.wrong.len(), c.wrong_more), (3, 2, 3, 77));
        assert_eq!((c.rounds[0].ready.len(), c.rounds[0].ready_more, c.rounds[0].total), (3, 4, 7));
        // The total counts, not the list the service cut.
        assert_eq!(calm(&FactoryPage { needs: needs(4), needs_total: 90, ..page() }, 0).needs_more, 87);
    }

    #[test]
    fn at_most_two_open_rounds_show() {
        let p = FactoryPage { rounds: vec![round("old", 1, 0), round("newest", 3, 0), round("newer", 2, 0)], ..page() };
        assert_eq!(calm(&p, 0).rounds.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["newest", "newer"]);
    }

    #[test]
    fn went_wrong_is_never_silent() {
        assert!(brief_markdown(&page(), 0, 150).contains("## Went wrong\nnothing"));
        assert!(brief_markdown(&page(), 0, 150).contains("## Needs you\nnothing"));
        // A broken factory file went wrong too.
        let p = FactoryPage { findings: vec![crate::works::Finding { level: FindingLevel::Error, line: 12, text: "\"limit\" is not a number.".into() }], ..page() };
        assert!(brief_markdown(&p, 0, 150).contains("- factory.yaml line 12: \"limit\" is not a number. The last good version is active."));
        assert_eq!(calm(&p, 0).headline, "One thing went wrong.");
        let p = FactoryPage { wrong: wrongs(30), ..page() };
        let text = brief_markdown(&p, 0, 17);
        assert!(text.contains("## Went wrong\n- Problem 0\n") && text.contains("and 29 more"), "{text}");
    }

    #[test]
    fn even_the_shortest_configured_brief_preserves_bad_news_and_its_budget() {
        let long = "word ".repeat(80);
        let p = FactoryPage { rounds: vec![round(&long, 1, 3)], needs: needs(5), wrong: wrongs(8), gaps: vec![long], ..page() };
        for limit in [20, 40, 80, 150] {
            let text = brief_markdown(&p, 0, limit);
            assert!(text.split_whitespace().count() <= limit as usize, "{text}");
            assert!(text.contains("## Went wrong") && text.contains("Problem 0") && text.contains("more") && text.contains('?'), "{text}");
        }
    }

    #[test]
    fn the_brief_keeps_the_order_and_the_length() {
        let long = |n: usize| (0..n).map(|i| format!("word{i}")).collect::<Vec<_>>().join(" ");
        let mut p = FactoryPage {
            rounds: vec![round("Monday", 1, 2)],
            needs: needs(2),
            wrong: wrongs(2),
            handled: vec![HandledView { text: "Repair".into(), proof: "test".into(), ..Default::default() }],
            goals: vec![GoalView { title: "Paint app 2.0".into(), ..Default::default() }, GoalView { rests: true, ..Default::default() }],
            ..page()
        };
        let text = brief_markdown(&p, 0, 150);
        let at: Vec<usize> = ["## Feedback round: Monday", "## Needs you", "## Went wrong", "## Handled without you\nOne thing, with a proof", "## Goals\n1 moves, 1 rests. At work: Paint app 2.0."].iter().map(|h| text.find(h).unwrap_or_else(|| panic!("{h}: {text}"))).collect();
        assert!(at.is_sorted(), "{text}");
        assert!(text.split_whitespace().count() <= 150);
        // Long texts: goals go first, then the handled line; nothing wrong is left out in silence.
        for need in &mut p.needs {
            need.title = long(35);
        }
        for w in &mut p.wrong {
            w.text = long(35);
        }
        p.wrong_total = 9;
        let text = brief_markdown(&p, 0, 150);
        assert!(text.split_whitespace().count() <= 150 && !text.contains("## Goals"), "{text}");
        assert!(text.contains("## Went wrong") && text.contains("and 7 more"), "{text}");
        // An old status says so before its lists.
        p.fresh = Fresh::At { ms: 0, old_after_ms: 1 };
        assert!(brief_markdown(&p, 3_600_000, 150).contains("What follows is from 1h ago."));
    }

    #[test]
    fn every_state_has_a_glyph_of_one_cell_and_its_own_word() {
        use unicode_width::UnicodeWidthStr;
        let runs = [RunState::Running, RunState::Idle, RunState::Paused, RunState::Held, RunState::Stopped, RunState::Failed, RunState::Unknown].map(|s| (s.glyph(), s.word()));
        let notes = [NoteState::Received, NoteState::Question, NoteState::InWork, NoteState::Ready, NoteState::Accepted, NoteState::NotRight, NoteState::Unknown].map(|s| (s.glyph(), s.word()));
        for set in [runs, notes] {
            for (i, (glyph, word)) in set.iter().enumerate() {
                assert_eq!(glyph.width(), 1, "{glyph}");
                assert!(!set[..i].iter().any(|(g, w)| g == glyph || w == word), "{glyph} {word}");
            }
        }
    }
}
