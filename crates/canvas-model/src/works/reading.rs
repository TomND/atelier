//! Reader-facing lines, separate from the original instructions and proof.

use super::{GoalView, LoopResult, LoopView, LoopWord, RequestView, RunView};
use crate::todos::{LogKind, Todo};

pub const WRITING: &str = "Write for the owner: outcome first, active verbs, one idea per sentence. Use at most 15 words each for summary and status. Explain what and why in the title. At start put the current action in the first line of the brief. At finish put the measured result or blocker in the report line. Distinguish found from fixed. Use Why, What was done, Evidence and Next for longer Markdown. Name the evidence. Keep raw paths, JSON and internal ids out of prose; use the dedicated fields.";

data! {
    pub struct Digest {
        pub offset_min: i32,
        pub done: u32,
        pub next: Vec<String>,
        pub blocked: Vec<String>,
        pub blocked_total: u32,
        pub background: Vec<String>,
        pub live: std::collections::BTreeMap<String, Reading>,
        pub activity: Vec<Event>,
    }

    pub struct Event {
        pub at_ms: u64,
        pub time: String,
        pub text: String,
        pub quiet: bool,
        pub todo: String,
    }

    pub struct Reading {
        pub summary: String,
        pub status: String,
        pub warning: String,
    }
}

fn machine(word: &str) -> bool {
    let word = word.trim_matches(['(', ')', ',', '.', ':', ';']);
    word.contains(['/', '\\', '{', '}', '`', '<', '>', '[', ']', '_']) || word.starts_with('#')
        || word.split_once('-').is_some_and(|(prefix, n)| !prefix.is_empty() && (matches!(prefix, "run" | "task" | "step" | "todo" | "ask") || prefix.chars().all(|c| c.is_ascii_uppercase())) && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        || (word.len() >= 12 && word.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
        || word.chars().count() > 48
}

pub fn lint(line: &str) -> Option<&'static str> {
    if line.trim().is_empty() { Some("Write one line.") }
    else if line.contains(char::is_control) || line.split_whitespace().count() > 15 || line.chars().count() > 140 { Some("Use one line of at most 15 words.") }
    else if line.split_whitespace().any(machine) || line.contains("**") { Some("Move paths, ids and markup to the source.") }
    else { None }
}

pub fn plain(source: &str, fallback: &str) -> String {
    for line in source.lines().take(12) {
        let line = line.trim();
        if line.starts_with(['{', '}']) || line.starts_with("```") || matches!(line.trim_start_matches('#').trim().trim_end_matches(':'), "Summary" | "Status" | "Why" | "Evidence" | "Next" | "What was done") { continue; }
        let labels;
        let line = if line.contains("](") {
            use pulldown_cmark::{Event, Parser};
            labels = Parser::new(line).fold(String::new(), |mut out, event| {
                if let Event::Text(text) = event { out.push_str(&text); }
                out
            });
            &labels
        } else { line };
        let mut words = Vec::new();
        let mut length = 0;
        let mut removed = false;
        for word in line.split_whitespace().take(48) {
            let word = word.trim_matches(['*', '•', '|']);
            removed = word.is_empty() || machine(word) || matches!(word, "-" | "+" | "–");
            if removed { continue; }
            length += word.chars().count() + 1;
            if length > 140 || words.len() == 15 { break; }
            words.push(word);
        }
        if removed && matches!(words.last().copied(), Some("in" | "at" | "from" | "to" | "for" | "on" | "see")) { words.pop(); }
        if !words.is_empty() { return crate::reports::clean_line(&words.join(" "), 140); }
    }
    fallback.to_owned()
}

impl Reading {
    pub fn new(summary: &str, status: &str) -> Self {
        let warning = lint(summary).map(|w| format!("Summary: {w}")).into_iter().chain(lint(status).map(|w| format!("Status: {w}"))).collect::<Vec<_>>().join(" ");
        Self { summary: plain(summary, "Untitled work"), status: plain(status, "No update yet"), warning }
    }

    pub fn goal(goal: &GoalView) -> Self {
        let status = format!("Steps active: {} · Blocked: {} · Requests ready: {}", goal.steps_in_work, goal.steps_blocked, goal.ready);
        Self::new(&goal.title, &status)
    }

    pub fn request(r: &RequestView) -> Self {
        let status = if r.of > 0 { format!("{} · {} of {} steps done", r.state.word(), r.done, r.of) } else { r.state.word().into() };
        Self::new(&r.title, &status)
    }

    pub fn run(r: &RunView) -> Self {
        let state = format!("{} {}", r.live_state().word(), r.stage);
        Self::new(&r.title, if r.error.is_empty() { &state } else { &r.error })
    }

    pub fn recurring(l: &LoopView) -> Self {
        Self::new(&l.name, if l.last.is_empty() { l.state.word() } else { &l.last })
    }

    pub fn todo(t: &Todo) -> Self {
        let result = t.log.iter().rev().find(|l| l.kind == LogKind::Note).map(|l| l.text.strip_prefix("submitted: ").unwrap_or(&l.text));
        let status = if t.status.closed() || t.status == crate::todos::Status::InReview { result }
            else if let Some(reason) = &t.blocked { Some(reason.as_str()) }
            else if t.status == crate::todos::Status::InProgress { t.body.lines().next() } else { None };
        Self::new(&t.title, status.unwrap_or(t.status.label()))
    }
}

impl Digest {
    pub fn minute(&self, at: u64) -> i64 { (at / 60_000) as i64 + i64::from(self.offset_min) }

    pub fn event(&mut self, at_ms: u64, text: String, quiet: bool, todo: String) {
        let minute = self.minute(at_ms).rem_euclid(1440);
        let time = format!("{:02}:{:02}", minute / 60, minute % 60);
        self.activity.push(Event { at_ms, time, text, quiet, todo });
    }

    /// Call once per loop: two checks can share a display name.
    pub fn checks(&mut self, name: &str, history: &[LoopResult]) {
        let mut days = std::collections::BTreeMap::new();
        let name = plain(name, "Recurring check");
        for result in history.iter().filter(|r| r.at_ms > 0) {
            let verb = match result.word {
                LoopWord::Nothing => {
                    let (at, count) = days.entry(self.minute(result.at_ms).div_euclid(1440)).or_insert((0, 0));
                    *at = result.at_ms.max(*at);
                    *count += 1;
                    continue;
                }
                LoopWord::Found => "finished",
                LoopWord::Failed => "failed",
                LoopWord::Unknown => "outcome unknown",
            };
            self.event(result.at_ms, format!("{name} {verb}: {}", plain(&result.line, "No details recorded")), false, String::new());
        }
        for (at, count) in days.into_values() {
            let noun = if count == 1 { "check" } else { "checks" };
            self.event(at, format!("{name}: {count} {noun} found nothing new"), true, String::new());
        }
    }
}

/// Only prose markup. No agent-supplied tags, URLs, images or attributes.
pub fn markdown(text: &str) -> String {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd, html};
    let events = Parser::new(text).filter_map(|e| match e {
        Event::Start(Tag::Link { .. } | Tag::Image { .. }) | Event::End(TagEnd::Link | TagEnd::Image) => None,
        Event::Html(s) | Event::InlineHtml(s) => Some(Event::Text(s)),
        Event::Text(s) | Event::Code(s) if s.split_whitespace().any(machine) => {
            let mut readable = String::new();
            if s.starts_with(char::is_whitespace) { readable.push(' '); }
            readable.push_str(&plain(&s, ""));
            if s.ends_with(char::is_whitespace) { readable.push(' '); }
            Some(Event::Text(readable.into()))
        }
        Event::Start(Tag::Heading { .. }) => Some(Event::Start(Tag::Strong)),
        Event::End(TagEnd::Heading(_)) => Some(Event::End(TagEnd::Strong)),
        _ => Some(e),
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::FactoryPage;

    #[test]
    fn legacy_summaries_drop_machine_lines_and_dangling_words() {
        assert_eq!(plain("## Summary\n{\"key\": \"not a summary\"}\nCheck links in docs/index.md", "empty"), "Check links");
        assert_eq!(plain("See [the audit](logs/a.md) for details", "empty"), "See the audit for details");
        assert_eq!(plain("run-380 checked the guide", "empty"), "checked the guide");
    }

    #[test]
    fn old_pages_and_noisy_lines() {
        let old: FactoryPage = serde_json::from_str("{}").unwrap();
        assert!(serde_json::to_value(old).unwrap().get("reading").is_none());
        for bad in ["PA-123", "runs/a/log.txt", r"C:\work\notes", "{\"found\":42}", "a\nb", &"word ".repeat(16)] {
            assert!(lint(bad).is_some(), "{bad}");
        }
        assert_eq!(lint("Found 42 faults; none fixed yet."), None);
        let item = Reading::new("PA-123 **Check links** in docs/index.md", "Checking links");
        assert_eq!(item.summary, "Check links");
        assert!(!item.warning.is_empty());
        let html = markdown("**Proof** <script>bad()</script> [click](https://example.org) ![image](file:///a)");
        assert!(html.contains("<strong>Proof</strong>"));
        assert!(!html.contains("<script") && !html.contains("href=") && !html.contains("<img"));
    }

    #[test]
    fn only_quiet_checks_coalesce_across_the_service_day() {
        let check = |minute: u64, word| LoopResult { at_ms: minute * 60_000, word, line: "42 faults found".into(), ..Default::default() };
        let history = vec![check(1379, LoopWord::Nothing), check(1380, LoopWord::Nothing), check(1381, LoopWord::Found), check(1382, LoopWord::Nothing), check(1383, LoopWord::Failed)];
        let mut feed = Digest { offset_min: 60, ..Default::default() };
        feed.checks("Links", &history);
        feed.checks("Spelling", &history[..2]);
        assert_eq!(feed.activity.len(), 6);
        assert!(feed.activity.iter().any(|a| a.time == "00:02" && a.text.contains("2 checks")));
        assert!(feed.activity.iter().any(|a| a.text.contains("Links finished: 42 faults found")));
        assert!(feed.activity.iter().any(|a| a.text.contains("Links failed")));
    }
}
