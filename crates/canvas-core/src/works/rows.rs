//! The page kit: a screen is a list of lines ([`Rows`]) made for one width,
//! with items (selectable lines), buttons, links and columns. [`draw`] shows
//! the part that fits, keeps the selected item in view and registers the
//! click targets.
//!
//! Every text goes through [`clean`] here, not at the callers: titles come
//! from agents and from outside, and one of them must not break a row, draw
//! outside its area or show other text than it holds.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::{Action, Hit};
pub(super) mod dashboard;
use crate::app::{App, Focus};
use crate::paint::{ACCENT, ATTENTION, FAINT, GRAY, MUTED, NEGATIVE, PANEL_HI, POSITIVE, TEXT, bold, fg, fill, put, text_width, truncate};

/// Longest text of a line (characters).
const LONGEST: usize = 400;
/// Fewest cells a title keeps beside a text at its right.
const TITLE: usize = 24;

/// A text as it may be drawn: one line, no control characters or marks that
/// turn its direction, at most 400 characters.
pub fn clean(text: &str) -> String {
    canvas_model::reports::clean_line(text, LONGEST)
}

/// As [`clean`], and all of it: for a text that a person decides on. What a
/// person does not see is marked in it.
pub fn clean_all(text: &str) -> String {
    canvas_model::reports::clean_line(&canvas_model::reports::show_hidden(text), usize::MAX)
}

/// `text` in lines of at most `width` cells, broken between words where that
/// is possible.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(2);
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let space = if line.is_empty() { 0 } else { 1 };
        if text_width(&line) + space + text_width(word) <= width {
            if space > 0 {
                line.push(' ');
            }
            line.push_str(word);
            continue;
        }
        if !line.is_empty() {
            out.push(std::mem::take(&mut line));
        }
        for c in word.chars() {
            let w = text_width(c.encode_utf8(&mut [0; 4]));
            if text_width(&line) + w > width {
                out.push(std::mem::take(&mut line));
            }
            line.push(c);
        }
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

/// At most `most` lines, the last one with `…` when something is left out.
fn wrap_to(text: &str, width: usize, most: usize) -> Vec<String> {
    let mut lines = wrap(text, width);
    if lines.len() > most {
        lines.truncate(most);
        if let Some(last) = lines.last_mut() {
            *last = truncate(&format!("{last} …"), width);
            if !last.ends_with('…') {
                last.push('…');
            }
        }
    }
    lines
}

/// What a line means. Its glyph and words say it too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Plain,
    Dim,
    Needs,
    Wrong,
    Good,
}

impl Tone {
    fn color(self) -> ratatui::style::Color {
        match self {
            Tone::Plain => GRAY,
            Tone::Dim => MUTED,
            Tone::Needs => ATTENTION,
            Tone::Wrong => NEGATIVE,
            Tone::Good => POSITIVE,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub label: String,
    pub action: Action,
    pub primary: bool,
    /// Why it cannot be used now (a click says it).
    pub off: Option<String>,
}

impl Button {
    pub fn new(label: &str, action: Action) -> Button {
        Button { label: label.to_owned(), action, primary: false, off: None }
    }

    pub fn primary(mut self) -> Button {
        self.primary = true;
        self
    }

    pub fn off_when(mut self, off: bool, why: &str) -> Button {
        if off {
            self.off = Some(why.to_owned());
        }
        self
    }

    fn text(&self, width: usize) -> String {
        format!("[{}]", truncate(&clean(&self.label), width.saturating_sub(2)))
    }

    fn style(&self) -> Style {
        match (&self.off, self.primary) {
            (Some(_), _) => fg(MUTED).add_modifier(Modifier::DIM),
            (None, true) => bold(ACCENT).bg(PANEL_HI),
            (None, false) => fg(TEXT).bg(PANEL_HI),
        }
    }

    fn action(&self) -> Action {
        match &self.off {
            Some(why) => Action::Say(why.clone()),
            None => self.action.clone(),
        }
    }
}

/// A line that can be selected.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    /// One cell (empty: none).
    pub glyph: &'static str,
    pub tone: Tone,
    pub text: String,
    /// Dimmed, under the text.
    pub detail: String,
    /// `detail` is what the person waits for: it is not dimmed.
    pub said: bool,
    /// At the right, else on a row of its own.
    pub right: String,
    /// After `right`, as a link: what `open` does.
    pub link: &'static str,
    pub buttons: Vec<Button>,
    /// Enter and a click (only views).
    pub open: Option<Action>,
    /// Its request is on the way ("sending…"; empty: none): this stands in
    /// place of the buttons, so nothing goes out twice.
    pub busy: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Span {
    x: u16,
    text: String,
    style: Style,
}

#[derive(Clone, Debug, PartialEq)]
struct Target {
    x: u16,
    w: u16,
    action: Action,
    button: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Line {
    spans: Vec<Span>,
    targets: Vec<Target>,
    /// An empty line that goes first when there is little room.
    soft: bool,
    /// Start columns of section labels, including side-by-side sections.
    labels: Vec<u16>,
    /// Native reading lines replaced by one semantic HTML detail.
    reading: Vec<(u16, bool)>,
}

/// Where an item is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Place {
    pub id: String,
    pub open: Option<Action>,
    pub top: usize,
    pub bottom: usize,
    pub x: u16,
    pub w: u16,
}

/// A screen's lines for one width. Text starts one cell in (the mark of the
/// selected item stands before it) and ends one cell before the edge.
#[derive(Clone, Debug, Default)]
pub struct Rows {
    pub width: u16,
    lines: Vec<Line>,
    places: Vec<Place>,
    /// Headings with their lines ("NEEDS YOU 1"): what is below the edge.
    headings: Vec<(usize, String)>,
    /// A column on the right starts there (a rule is drawn before it).
    rule_at: Vec<(u16, usize, usize)>,
    /// Full-width status strip (stages or health links) in the web view.
    pub(super) strip: Option<std::ops::Range<usize>>,
    pub(super) panels: Vec<(std::ops::Range<usize>, usize)>,
}

impl Rows {
    pub(super) fn reading_since(&mut self, start: usize) {
        for (i, line) in self.lines[start..].iter_mut().enumerate() { line.reading.push((1, i == 0)); }
    }

    pub fn new(width: u16) -> Rows {
        Rows { width, ..Rows::default() }
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    fn room(&self) -> usize {
        self.width.saturating_sub(2) as usize
    }

    pub fn gap(&mut self) {
        // Never two in a row, and none at the top.
        match self.lines.last_mut() {
            Some(last) if last.spans.is_empty() => last.soft = false,
            Some(_) => self.lines.push(Line::default()),
            None => {}
        }
    }

    /// An empty line where there is room for one ([`Rows::fit`]).
    pub fn air(&mut self) {
        if self.lines.last().is_some_and(|l| !l.spans.is_empty()) {
            self.lines.push(Line { soft: true, ..Line::default() });
        }
    }

    /// Without the empty lines of [`Rows::air`] when all of it is higher than `height`.
    pub fn fit(mut self, height: usize) -> Rows {
        if self.lines.len() <= height {
            return self;
        }
        // The new place of each line, and of the end.
        let mut at = vec![0];
        for line in &self.lines {
            at.push(at[at.len() - 1] + usize::from(!line.soft));
        }
        self.lines.retain(|l| !l.soft);
        for place in &mut self.places {
            (place.top, place.bottom) = (at[place.top], at[place.bottom]);
        }
        for (line, _) in &mut self.headings {
            *line = at[*line];
        }
        for (_, from, to) in &mut self.rule_at {
            (*from, *to) = (at[*from], at[*to]);
        }
        self
    }

    pub fn rule(&mut self) {
        self.line(vec![("─".repeat(self.room()), fg(FAINT))]);
    }

    /// Spans one after the other, from the text's edge.
    pub fn line(&mut self, spans: Vec<(String, Style)>) {
        let mut line = Line::default();
        let mut x = 1u16;
        for (text, style) in spans {
            let room = (self.width.saturating_sub(1)).saturating_sub(x) as usize;
            let text = truncate(&clean_keep(&text), room);
            let w = text_width(&text) as u16;
            line.spans.push(Span { x, text, style });
            x += w;
        }
        self.lines.push(line);
    }

    /// One paragraph. A new line in it is a space: no text can make rows
    /// that look like the page's own.
    pub fn text(&mut self, text: &str, style: Style) {
        self.paragraph(&clean(text), style);
    }

    /// As [`Rows::text`], never cut.
    pub fn whole(&mut self, text: &str, style: Style) {
        self.paragraph(&clean_all(text), style);
    }

    fn paragraph(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        for l in wrap(text, self.room()) {
            self.lines.push(Line { spans: vec![Span { x: 1, text: l, style }], ..Line::default() });
        }
    }

    /// Parts with " · " between them. A line ends only after a part: a mark
    /// stays with its number and its word.
    fn parts(&mut self, start: &str, parts: &[String], style: Style) {
        let mut line = start.to_owned();
        for (i, part) in parts.iter().enumerate() {
            let part = clean(part);
            let part = if i + 1 < parts.len() { format!("{part} ·") } else { part };
            if !line.trim().is_empty() && text_width(&line) + 1 + text_width(&part) > self.room() {
                self.paragraph(line.trim_end(), style);
                line.clear();
            }
            if !line.is_empty() && !line.ends_with(' ') {
                line.push(' ');
            }
            line.push_str(&part);
        }
        self.paragraph(&line, style);
    }

    /// The words of an agent or of someone outside, with their lines: a bar
    /// before each says that they are not the page's. Never cut.
    pub fn quote(&mut self, text: &str, style: Style) {
        let room = self.room().saturating_sub(2);
        for part in text.trim().lines() {
            for l in wrap(&clean_all(part), room) {
                self.lines.push(Line { spans: vec![Span { x: 1, text: "│".into(), style: fg(MUTED) }, Span { x: 3, text: l, style }], ..Line::default() });
            }
        }
    }

    /// An item with this id is here.
    pub(crate) fn has(&self, id: &str) -> bool {
        self.places.iter().any(|p| p.id == id)
    }

    pub fn heading(&mut self, text: &str, count: Option<u32>, link: Option<(&str, Action)>) {
        self.heading_in(Tone::Plain, text, count, link);
    }

    pub fn heading_in(&mut self, tone: Tone, text: &str, count: Option<u32>, link: Option<(&str, Action)>) {
        let title = match count {
            Some(n) => format!("{} {n}", clean(text)),
            None => clean(text),
        };
        let mut line = Line::default();
        let link_w = link.as_ref().map_or(0, |(t, _)| text_width(t) + 2);
        line.spans.push(Span { x: 1, text: truncate(&title, self.room().saturating_sub(link_w)), style: bold(tone.color()) });
        if let Some((text, action)) = link {
            let w = text_width(text) as u16;
            let x = self.width.saturating_sub(1 + w);
            line.spans.push(Span { x, text: text.to_owned(), style: fg(ACCENT) });
            line.targets.push(Target { x, w, action, button: false });
        }
        self.headings.push((self.lines.len(), title));
        line.labels.push(1);
        self.lines.push(line);
    }

    /// The first line of a screen: its name and what can be done with it.
    pub fn title(&mut self, text: &str, buttons: Vec<Button>) {
        let title = truncate(&clean(text), self.room());
        let w = text_width(&title);
        self.lines.push(Line { spans: vec![Span { x: 1, text: title, style: bold(TEXT) }], ..Line::default() });
        self.place_buttons(&buttons, Some(w + 1), 1);
    }

    /// A screen's name with its views: the one shown in brackets.
    pub fn tabs(&mut self, title: &str, tabs: &[(&str, bool, Action)]) {
        let texts: Vec<String> = tabs.iter().map(|(t, on, _)| if *on { format!("[ {t} ]") } else { format!(" {t} ") }).collect();
        let all: usize = texts.iter().map(|t| text_width(t) + 1).sum::<usize>() - 1;
        let room = self.room();
        let beside = all + 12 <= room;
        let title = truncate(&clean(title), if beside { room - all - 2 } else { room });
        self.lines.push(Line { spans: vec![Span { x: 1, text: title, style: bold(TEXT) }], ..Line::default() });
        if !beside {
            self.lines.push(Line::default());
        }
        let mut x = if beside { self.width as usize - 1 - all } else { 1 };
        for ((_, on, action), text) in tabs.iter().zip(texts) {
            let w = text_width(&text);
            if let Some(line) = self.lines.last_mut() {
                line.targets.push(Target { x: x as u16, w: w as u16, action: action.clone(), button: false });
                line.spans.push(Span { x: x as u16, text, style: if *on { bold(ACCENT).bg(PANEL_HI) } else { fg(GRAY) } });
            }
            x += w + 1;
        }
    }

    /// A line that is a link.
    pub fn link(&mut self, text: &str, action: Action) {
        let text = truncate(&clean(text), self.room());
        let w = text_width(&text) as u16;
        self.lines.push(Line { spans: vec![Span { x: 1, text, style: fg(ACCENT) }], targets: vec![Target { x: 1, w, action, button: false }], ..Line::default() });
    }

    /// A text (it wraps) with links after it, at the right edge when they fit there.
    pub fn links(&mut self, text: &str, links: Vec<(&str, Action)>) {
        self.text(text, fg(GRAY));
        self.links_after(links);
    }

    /// As [`Rows::links`], for a text of parts that are not broken: "✗ 1 missed".
    pub fn part_links(&mut self, start: &str, parts: &[String], links: Vec<(&str, Action)>) {
        self.parts(start, parts, fg(GRAY));
        self.links_after(links);
    }

    /// Text of parts that are not broken.
    pub fn part_text(&mut self, parts: &[String], style: Style) {
        self.parts("", parts, style);
    }

    fn links_after(&mut self, links: Vec<(&str, Action)>) {
        let all: usize = links.iter().map(|(t, _)| text_width(t) + 3).sum::<usize>().saturating_sub(3);
        let end = self.lines.last().and_then(|l| l.spans.last()).map_or(1, |s| s.x as usize + text_width(&s.text));
        let edge = self.width.saturating_sub(1) as usize;
        let mut x = if end + 2 + all <= edge {
            edge - all
        } else {
            self.lines.push(Line::default());
            1
        };
        for (i, (text, action)) in links.into_iter().enumerate() {
            let Some(line) = self.lines.last_mut() else { return };
            if i > 0 {
                line.spans.push(Span { x: x as u16, text: " · ".into(), style: fg(MUTED) });
                x += 3;
            }
            let w = text_width(text);
            line.spans.push(Span { x: x as u16, text: text.to_owned(), style: fg(ACCENT) });
            line.targets.push(Target { x: x as u16, w: w as u16, action, button: false });
            x += w;
        }
    }

    /// Buttons on rows of their own.
    pub fn buttons(&mut self, buttons: Vec<Button>) {
        self.place_buttons(&buttons, None, 1);
    }

    /// Whether all of `buttons` stand whole at the right of a text that ends at `end`.
    fn fit_beside(&self, buttons: &[Button], end: usize) -> bool {
        let all: usize = buttons.iter().map(|b| text_width(&b.text(self.room())) + 1).sum();
        end + 1 + all <= self.width.saturating_sub(1) as usize
    }

    /// `after`: the last line's text ends there, and the buttons go at its
    /// right edge when all of them fit; else they take new rows from `x`,
    /// each whole.
    fn place_buttons(&mut self, buttons: &[Button], after: Option<usize>, x: u16) {
        if buttons.is_empty() {
            return;
        }
        let widest = (self.width.saturating_sub(1 + x)) as usize;
        let texts: Vec<String> = buttons.iter().map(|b| b.text(widest)).collect();
        let all: usize = texts.iter().map(|t| text_width(t) + 1).sum::<usize>() - 1;
        let edge = self.width.saturating_sub(1) as usize;
        let beside = after.is_some_and(|end| self.fit_beside(buttons, end));
        let mut at = if beside { edge - all } else { x as usize };
        if !beside {
            self.lines.push(Line::default());
        }
        for (button, text) in buttons.iter().zip(texts) {
            let w = text_width(&text);
            if at > x as usize && at + w > edge {
                self.lines.push(Line::default());
                at = x as usize;
            }
            if let Some(line) = self.lines.last_mut() {
                line.spans.push(Span { x: at as u16, text, style: button.style() });
                line.targets.push(Target { x: at as u16, w: w as u16, action: button.action(), button: true });
            }
            at += w + 1;
        }
    }

    pub fn item(&mut self, item: Item) {
        let top = self.lines.len();
        let edge = self.width.saturating_sub(1) as usize;
        let x = if item.glyph.is_empty() { 1usize } else { 3 };
        let room = edge.saturating_sub(x);
        let text = clean(&item.text);
        let link = if item.busy.is_empty() { item.link } else { "" };
        let gap = if link.is_empty() { "" } else { "   " };
        let right = if item.busy.is_empty() { truncate(&clean(&item.right), room.saturating_sub(text_width(link) + gap.len())) + gap + link } else { item.busy.clone() };
        let right_at = |x: usize, style: Style| {
            let words = right[..right.len() - link.len()].trim_end().to_owned();
            let mut spans = vec![Span { x: x as u16, text: words, style }];
            if !link.is_empty() {
                spans.push(Span { x: (x + text_width(&right) - text_width(link)) as u16, text: link.to_owned(), style: fg(ACCENT) });
            }
            spans
        };
        let (title_w, right_w) = (text_width(&text), text_width(&right));
        // Beside the title: whole when there is little room, else the title
        // may take a second line for it.
        let fits = title_w + 2 + right_w <= room;
        let beside = !right.is_empty() && (fits || self.width >= 84 && room.saturating_sub(right_w + 2) >= TITLE.max(room / 2));
        let title_room = if beside { room - right_w - 2 } else { room };
        let style = if item.tone == Tone::Dim { fg(MUTED) } else { fg(TEXT) };
        let lines = wrap_to(&text, title_room, 2);
        let one = lines.len() == 1;
        for (i, l) in lines.into_iter().enumerate() {
            let mut line = Line::default();
            if i == 0 {
                if !item.glyph.is_empty() {
                    line.spans.push(Span { x: 1, text: item.glyph.to_owned(), style: bold(item.tone.color()) });
                }
                if beside {
                    line.spans.extend(right_at(edge - right_w, fg(GRAY)));
                }
            }
            line.spans.push(Span { x: x as u16, text: l, style });
            self.lines.push(line);
        }
        if !right.is_empty() && !beside {
            self.lines.push(Line { spans: right_at(x, fg(MUTED)), ..Line::default() });
        }
        let detail = clean(&item.detail);
        let buttons = if item.busy.is_empty() { &item.buttons[..] } else { &[] };
        // Buttons stand beside a title of one line, else under everything.
        let alone = one && self.lines.len() == top + 1 && !beside && self.fit_beside(buttons, x + title_w);
        if alone {
            self.place_buttons(buttons, Some(x + title_w), x as u16);
        }
        if !detail.is_empty() {
            for l in wrap_to(&detail, room, 3) {
                self.lines.push(Line { spans: vec![Span { x: x as u16, text: l, style: fg(if item.said { TEXT } else { MUTED }) }], ..Line::default() });
            }
        }
        if !alone {
            self.place_buttons(buttons, None, x as u16);
        }
        let bottom = self.lines.len();
        if item.open.is_some() || !item.buttons.is_empty() {
            if let Some(open) = &item.open {
                for line in &mut self.lines[top..bottom] {
                    line.targets.push(Target { x: 0, w: self.width, action: open.clone(), button: false });
                }
            }
            self.places.push(Place { id: item.id, open: item.open, top, bottom, x: 0, w: self.width });
        }
    }

    /// Everything of `other` below this.
    pub fn append(&mut self, other: Rows) {
        let by = self.lines.len();
        self.panels.extend(other.panels.into_iter().map(|(r, i)| (r.start + by..r.end + by, i)));
        if let Some(range) = other.strip {
            self.strip = Some(range.start + by..range.end + by);
        }
        self.places.extend(other.places.into_iter().map(|p| Place { top: p.top + by, bottom: p.bottom + by, ..p }));
        self.headings.extend(other.headings.into_iter().map(|(l, t)| (l + by, t)));
        self.rule_at.extend(other.rule_at.into_iter().map(|(x, a, b)| (x, a + by, b + by)));
        self.lines.extend(other.lines);
    }

    /// `inner` (4 cells narrower than these rows) in a frame with a title,
    /// as one selectable item.
    pub fn framed(&mut self, id: String, title: &str, foot: &str, inner: Rows) {
        let top = self.lines.len();
        let w = self.width.saturating_sub(2) as usize;
        let edge = fg(GRAY);
        let (title, foot) = (truncate(&clean(title), w.saturating_sub(6)), truncate(&clean(foot), w.saturating_sub(6)));
        let bar = "─".repeat(w.saturating_sub(4 + text_width(&title)));
        self.lines.push(Line { spans: vec![Span { x: 1, text: format!("┌ {title} {bar}┐"), style: edge }], ..Line::default() });
        for line in inner.lines {
            let mut spans = vec![Span { x: 1, text: "│".into(), style: edge }];
            spans.extend(line.spans.into_iter().map(|s| Span { x: s.x + 2, ..s }));
            spans.push(Span { x: self.width.saturating_sub(2), text: "│".into(), style: edge });
            self.lines.push(Line { spans, targets: line.targets.into_iter().map(|t| Target { x: t.x + 2, ..t }).collect(), ..Line::default() });
        }
        self.lines.push(Line { spans: vec![Span { x: 1, text: format!("└{} {foot} ┘", "─".repeat(w.saturating_sub(4 + text_width(&foot)))), style: edge }], ..Line::default() });
        self.places.push(Place { id, open: None, top, bottom: self.lines.len(), x: 0, w: self.width });
    }

    /// Buttons that change something say `why` instead.
    pub fn disarm(&mut self, why: &str) {
        for target in self.lines.iter_mut().flat_map(|l| &mut l.targets) {
            if target.action.acts() {
                target.action = Action::Say(why.to_owned());
            }
        }
    }

    /// Buttons that `is` names are dimmed, and say `why` instead.
    pub fn refuse(&mut self, why: &str, is: impl Fn(&Action) -> bool) {
        for line in &mut self.lines {
            for target in line.targets.iter_mut().filter(|target| is(&target.action)) {
                target.action = Action::Say(why.to_owned());
                for span in line.spans.iter_mut().filter(|span| span.x == target.x) {
                    span.style = fg(MUTED).add_modifier(Modifier::DIM);
                }
            }
        }
    }

    /// Not of now: everything dimmed, and buttons that change something say
    /// `why` instead.
    pub fn quiet(&mut self, why: &str) {
        for span in self.lines.iter_mut().flat_map(|l| &mut l.spans) {
            span.style = fg(MUTED);
        }
        self.disarm(why);
    }

    /// The lines as text (tests, the preview without colours).
    pub fn plain(&self) -> Vec<String> {
        let area = Rect::new(0, 0, self.width, self.lines.len().min(u16::MAX as usize) as u16);
        let mut buf = Buffer::empty(area);
        for (y, line) in self.lines.iter().enumerate() {
            for span in &line.spans {
                put(&mut buf, span.x as i32, y as i32, &span.text, span.style, area);
            }
        }
        (0..area.height).map(|y| (0..area.width).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_owned()).collect()
    }

    /// The rows' lines as text.
    pub fn into_lines(self) -> Vec<String> {
        self.plain()
    }
}

/// As [`clean`], but the spaces stay (drawings, sparklines, aligned text).
fn clean_keep(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')).take(LONGEST).collect()
}

/// Two columns side by side, `gap` cells apart with a rule between them.
pub fn columns(left: Rows, right: Rows, gap: u16) -> Rows {
    let shift = left.width + gap;
    let mut out = Rows::new(shift + right.width);
    let height = left.lines.len().max(right.lines.len());
    out.rule_at = left.rule_at;
    if gap > 0 {
        out.rule_at.push((left.width + gap / 2, 0, height));
    }
    out.rule_at.extend(right.rule_at.into_iter().map(|(x, a, b)| (x + shift, a, b)));
    out.places = left.places;
    out.places.extend(right.places.into_iter().map(|p| Place { x: p.x + shift, ..p }));
    out.headings = left.headings;
    out.headings.extend(right.headings);
    let (mut l, mut r) = (left.lines.into_iter(), right.lines.into_iter());
    for _ in 0..height {
        let mut line = l.next().unwrap_or_default();
        let other = r.next().unwrap_or_default();
        line.soft = false;
        line.labels.extend(other.labels.into_iter().map(|x| x + shift));
        line.reading.extend(other.reading.into_iter().map(|(x, first)| (x + shift, first)));
        line.spans.extend(other.spans.into_iter().map(|s| Span { x: s.x + shift, ..s }));
        line.targets.extend(other.targets.into_iter().map(|t| Target { x: t.x + shift, ..t }));
        out.lines.push(line);
    }
    out
}

/// What was drawn last: the keyboard works on it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Drawn {
    pub places: Vec<Place>,
    /// The buttons in reading order, with their lines (Tab goes through them, Space presses).
    pub buttons: Vec<(Action, usize)>,
    pub lines: usize,
    pub height: usize,
    /// Headings below the edge.
    pub below: Vec<String>,
}

/// Draws the part of `rows` that fits `area`, with the selected item marked.
pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect, rows: &Rows) {
    let screen = app.works.screen;
    let height = area.height as usize;
    let selected = settle(app, rows);
    let mut top = app.works.scroll.get(&screen).copied().unwrap_or(0).min(rows.lines.len().saturating_sub(height));
    // A restored selection can be below the first viewport. Reveal it once,
    // before deciding which visible tile documents to load.
    if (std::mem::take(&mut app.works.reveal) || (screen == super::Screen::Overview && app.works.drawn.height == 0))
        && let Some(place) = selected.map(|i| &rows.places[i])
    {
        // The first items bring the title above them along.
        let first = if selected == Some(0) { 0 } else { place.top };
        if place.bottom > top + height {
            top = place.bottom - height;
        }
        if first < top {
            top = first.max(place.bottom.saturating_sub(height));
        }
    }
    app.works.scroll.insert(screen, top);
    let focused = app.focus == Focus::Canvas && !app.works.tell.active;
    if let Some(place) = selected.map(|i| &rows.places[i]) {
        for line in place.top.max(top)..place.bottom.min(top + height) {
            let y = area.y as i32 + (line - top) as i32;
            let x = area.x as i32 + place.x as i32;
            if line == place.top {
                fill(buf, x, y, place.w as i32, 1, Style::default().bg(PANEL_HI), area);
            }
            put(buf, x, y, "▎", fg(if focused { ACCENT } else { GRAY }), area);
        }
    }
    for (x, from, to) in &rows.rule_at {
        for line in (*from).max(top)..(*to).min(top + height) {
            put(buf, area.x as i32 + *x as i32, area.y as i32 + (line - top) as i32, "│", fg(FAINT), area);
        }
    }
    let mut buttons = Vec::new();
    let chosen = app.works.button;
    for (i, line) in rows.lines.iter().enumerate() {
        let y = (i >= top && i < top + height).then(|| area.y + (i - top) as u16);
        for span in &line.spans {
            if let Some(y) = y {
                put(buf, area.x as i32 + span.x as i32, y as i32, &span.text, span.style, area);
            }
        }
        // Buttons lie over the line they stand on: their targets go first.
        for target in line.targets.iter().filter(|t| t.button).chain(line.targets.iter().filter(|t| !t.button)) {
            if target.button {
                if chosen == Some(buttons.len())
                    && let Some(y) = y
                {
                    let rect = Rect::new(area.x + target.x, y, target.w, 1).intersection(area);
                    buf.set_style(rect, Style::default().add_modifier(Modifier::REVERSED));
                }
                buttons.push((target.action.clone(), i));
            }
            if let Some(y) = y {
                let rect = Rect::new(area.x + target.x, y, target.w, 1).intersection(area);
                if rect.width > 0 {
                    app.layout.hits.push((rect, crate::dialogs::Hit::Works(Hit::Do(target.action.clone()))));
                }
            }
        }
    }
    let below = rows.headings.iter().filter(|(l, _)| *l + 1 >= top + height).map(|(_, t)| t.clone()).collect();
    app.works.drawn = Drawn { places: rows.places.clone(), buttons, lines: rows.lines.len(), height, below };
}

/// The selected item's index: the one with the selected id; when that is
/// gone, the item that is at its place now.
fn settle(app: &mut App, rows: &Rows) -> Option<usize> {
    let screen = app.works.screen;
    // The calm view marks no line until a person moves; a list shows the
    // detail of one from the start.
    let id = match app.works.selected.get(&screen) {
        Some(id) => id.clone(),
        None if screen == super::Screen::Overview => return None,
        None => rows.places.first()?.id.clone(),
    };
    let found = rows.places.iter().position(|p| p.id == id);
    let at = match found {
        Some(at) => at,
        // What a person opened is not here: nothing stands in for it.
        None if app.works.target.as_ref().is_some_and(|(s, item)| *s == screen && *item == id) => return None,
        None if rows.places.is_empty() => {
            app.works.selected.remove(&screen);
            return None;
        }
        None => app.works.sel_at.get(&screen).copied().unwrap_or(0).min(rows.places.len() - 1),
    };
    app.works.sel_at.insert(screen, at);
    let id = rows.places[at].id.clone();
    if super::data::current(app).is_some_and(|page| super::is_listed(page, screen, &id)) {
        app.works.chosen.insert(screen, id.clone());
    }
    app.works.selected.insert(screen, id);
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::super::tests::shown;
    use super::*;

    fn say(text: &str) -> Action {
        Action::Say(text.into())
    }

    fn draw_in(rows: &Rows, area: Rect) -> (Buffer, App) {
        let (mut app, _sent) = shown(vec![crate::works::demo::paint_app()]);
        app.layout.hits.clear();
        let mut buf = Buffer::empty(Rect::new(0, 0, area.right() + 4, area.bottom() + 4));
        for cell in &mut buf.content {
            cell.set_symbol("#");
        }
        for y in area.y..area.bottom() {
            fill(&mut buf, area.x as i32, y as i32, area.width as i32, 1, Style::default(), area);
        }
        draw(&mut app, &mut buf, area, rows);
        (buf, app)
    }

    #[test]
    fn hostile_text_stays_in_its_row() {
        for title in ["a\r\nb\u{202e}c".to_owned(), "x".repeat(5_000), "中文".repeat(200), format!("{}\u{7}\u{1b}[31m", "word ".repeat(300))] {
            for width in [20u16, 56, 86] {
                let mut rows = Rows::new(width);
                rows.title(&title, vec![Button::new(&title, say("t"))]);
                rows.heading(&title, Some(3), Some(("open", say("h"))));
                rows.item(Item { id: "1".into(), glyph: "◆", text: title.clone(), detail: title.clone(), right: title.clone(), buttons: vec![Button::new(&title, say("b")); 2], open: Some(say("o")), ..Item::default() });
                rows.line(vec![(title.clone(), Style::default()), (title.clone(), Style::default())]);
                rows.text(&title, Style::default());
                rows.quote(&title, Style::default());
                let height = rows.len() as u16;
                let area = Rect::new(3, 2, width, height);
                let (buf, app) = draw_in(&rows, area);
                for y in 0..buf.area.height {
                    for x in 0..buf.area.width {
                        let symbol = buf[(x, y)].symbol();
                        assert!(!symbol.chars().any(|c| c.is_control() || ('\u{202a}'..='\u{202e}').contains(&c)), "{symbol:?}");
                        if !crate::paint::rect_contains(area, x, y) {
                            assert_eq!(symbol, "#", "outside at {x},{y}, width {width}");
                        }
                    }
                }
                for y in area.y..area.bottom() {
                    let row: String = (area.x..area.right()).map(|x| buf[(x, y)].symbol()).collect();
                    assert_eq!(text_width(&row), width as usize, "{row:?}");
                }
                assert!(app.layout.hits.iter().all(|(r, _)| r.intersection(area) == *r));
            }
        }
    }

    #[test]
    fn empty_lines_go_first_and_everything_keeps_its_place() {
        let mut rows = Rows::new(40);
        rows.heading("ONE", None, None);
        rows.text("nothing", Style::default());
        rows.air();
        rows.heading("TWO", None, None);
        rows.item(Item { id: "a".into(), text: "first".into(), open: Some(say("a")), ..Item::default() });
        rows.gap();
        rows.heading("THREE", None, None);
        assert_eq!(rows.clone().fit(7).plain(), [" ONE", " nothing", "", " TWO", " first", "", " THREE"]);
        let small = rows.fit(6);
        assert_eq!(small.plain(), [" ONE", " nothing", " TWO", " first", "", " THREE"]);
        assert_eq!((small.places[0].top, small.places[0].bottom), (3, 4));
        assert_eq!(small.headings.iter().map(|(l, _)| *l).collect::<Vec<_>>(), [0, 2, 5]);
    }

    #[test]
    fn a_line_ends_between_parts_never_in_one() {
        let parts = ["✓ 1 on time", "✗ 1 missed", "○ 1 new"].map(str::to_owned);
        for width in 14..50 {
            let mut rows = Rows::new(width);
            rows.part_links("LOOPS", &parts, vec![("open", say("o"))]);
            let text = rows.plain().join("\n");
            assert!(parts.iter().all(|p| text.contains(p.as_str())), "width {width}:\n{text}");
        }
    }

    #[test]
    fn a_link_stands_apart_in_its_colour() {
        let mut rows = Rows::new(90);
        rows.item(Item { id: "1".into(), text: "A faster start".into(), right: "Build · 9m".into(), link: "view", open: Some(say("o")), ..Item::default() });
        assert!(rows.plain()[0].ends_with("Build · 9m   view"), "{:?}", rows.plain());
        assert!(rows.lines[0].spans.iter().any(|s| s.text == "view" && s.style == fg(ACCENT)));
    }

    #[test]
    fn a_button_is_never_cut() {
        let mut rows = Rows::new(24);
        let labels = ["Keep it as it is", "Change it now", "Ask me again"];
        rows.buttons(labels.iter().map(|l| Button::new(l, say(l))).collect());
        assert_eq!(rows.plain(), [" [Keep it as it is]", " [Change it now]", " [Ask me again]"]);
        let (_, app) = draw_in(&rows, Rect::new(0, 0, 24, 5));
        let widths: Vec<u16> = app.layout.hits.iter().map(|(r, _)| r.width).collect();
        assert_eq!(widths, labels.map(|l| l.len() as u16 + 2));
    }

    #[test]
    fn the_right_text_moves_down_when_the_title_gets_too_short() {
        let item = Item { id: "1".into(), text: "t".repeat(40), right: "r".repeat(20), ..Item::default() };
        let of = |width| {
            let mut rows = Rows::new(width);
            rows.item(item.clone());
            rows.plain()
        };
        assert_eq!(of(56), [format!(" {}", "t".repeat(40)), format!(" {}", "r".repeat(20))]);
        assert_eq!(of(86).len(), 1);
    }

    #[test]
    fn selection_survives_new_data() {
        let list = |ids: &[&str]| {
            let mut rows = Rows::new(40);
            for id in ids {
                rows.item(Item { id: (*id).into(), text: format!("Line {id}"), open: Some(say(id)), ..Item::default() });
            }
            rows
        };
        let (mut app, _sent) = shown(vec![crate::works::demo::paint_app()]);
        let area = Rect::new(0, 0, 40, 10);
        let mut buf = Buffer::empty(area);
        let screen = app.works.screen;
        app.works.selected.insert(screen, "b".into());
        for (ids, selected) in [(&["a", "b", "c"][..], "b"), (&["x", "y", "a", "b", "c"], "b"), (&["x", "y", "a", "c"], "c"), (&["x"], "x")] {
            draw(&mut app, &mut buf, area, &list(ids));
            assert_eq!(app.works.selected[&screen], selected, "{ids:?}");
        }
        draw(&mut app, &mut buf, area, &list(&[]));
        assert!(!app.works.selected.contains_key(&screen));
    }

    #[test]
    fn columns_keep_their_clicks_and_items() {
        let (mut left, mut right) = (Rows::new(30), Rows::new(30));
        left.item(Item { id: "l".into(), text: "Left".into(), open: Some(say("l")), ..Item::default() });
        right.heading("Right", None, None);
        right.buttons(vec![Button::new("Do", say("r"))]);
        let rows = columns(left, right, 2);
        assert_eq!((rows.width, rows.len()), (62, 2));
        let (buf, app) = draw_in(&rows, Rect::new(0, 0, 62, 2));
        assert_eq!(buf[(31, 1)].symbol(), "│");
        let button = app.layout.hits.iter().find(|(_, h)| *h == crate::dialogs::Hit::Works(Hit::Do(say("r")))).unwrap();
        assert_eq!(button.0, Rect::new(33, 1, 4, 1));
    }

    #[test]
    fn what_is_not_of_now_cannot_be_pressed() {
        let mut rows = Rows::new(60);
        let act = Action::NotRight("n".into());
        assert!(act.acts() && !Action::Add.acts());
        rows.buttons(vec![Button::new("Not right", act), Button::new("How", Action::Add)]);
        rows.quiet("No connection.");
        let (_, app) = draw_in(&rows, Rect::new(0, 0, 60, 1));
        let actions: Vec<_> = app.layout.hits.iter().map(|(_, h)| h.clone()).collect();
        assert_eq!(actions, [say("No connection."), Action::Add].map(|a| crate::dialogs::Hit::Works(Hit::Do(a))));
    }
}
