//! Tiles: what the factory itself shows, from small data files. A tile always
//! has a frame that says it comes from the factory, and stands after the
//! page's own parts: it cannot look like "Needs you", the state or a control.

use canvas_model::works::{FactoryPage, LineState, TileBody, TileKind, TileView};

use super::loops::{number, spark};
use super::overview::NORMAL;
use super::rows::{Button, Item, Rows, Tone, clean, columns, wrap};
use super::{Action, data, needs, pages};
use crate::app::App;
use crate::paint::{ATTENTION, GRAY, MUTED, TEXT, bold, fg, text_width, truncate};
use crate::paths::format_age;
use crate::reports_model::{Content, Format};

/// Most tiles on the calm view.
pub const PINNED: usize = 2;
/// Most lines of a text in a tile, and of a table or a list.
const TEXT_LINES: usize = 12;
const LINES: usize = 10;

/// All tiles, side by side where there is room.
pub fn all(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let two = width >= NORMAL;
    let w = if two { (width - 2) / 2 } else { width };
    let mut left = Rows::new(w);
    let mut right = Rows::new(if two { width - w - 2 } else { width });
    for tile in &page.tiles {
        // The shorter column takes the next one.
        let column = if two && right.len() < left.len() { &mut right } else { &mut left };
        let width = column.width;
        column.append(draw_tile(app, page, tile, width));
    }
    if two { columns(left, right, 0) } else { left }
}

/// One tile in its frame.
pub fn draw_tile(app: &App, page: &FactoryPage, tile: &TileView, width: u16) -> Rows {
    let age = if tile.at_ms > 0 { format!("{} ago", format_age(tile.at_ms, data::now(app))) } else { "age not known".into() };
    let mut inner = Rows::new(width.saturating_sub(4));
    if tile.error.is_empty() {
        body(app, page, tile, &mut inner);
    } else {
        let error = clean(&tile.error);
        let named = tile.source.is_empty() || error.starts_with(&tile.source);
        inner.text(&if named { format!("! {error}") } else { format!("! {}: {error}", clean(&tile.source)) }, bold(ATTENTION));
    }
    let others = page.tiles.iter().filter(|t| t.pinned && t.id != tile.id).count();
    match data::busy(app, &format!("tile:{}", tile.id)) {
        busy if !busy.is_empty() => inner.text(&busy, fg(TEXT)),
        _ => inner.buttons(vec![if tile.pinned {
            Button::new("Take it off the calm view", Action::PinTile { tile: tile.id.clone(), on: false })
        } else {
            Button::new("Show on the calm view", Action::PinTile { tile: tile.id.clone(), on: true }).off_when(others >= PINNED, "Two tiles are on the calm view. Take one off first.")
        }]),
    }
    let mut rows = Rows::new(width);
    // The title in quotes: it is the factory's word, not the page's.
    let title = truncate(&clean(&tile.title), (width as usize).saturating_sub(28).max(10));
    rows.framed(format!("tile:{}", tile.id), &format!("\"{title}\" from this factory"), &age, inner);
    rows
}

fn measure(value: f64, unit: &str, limit: Option<f64>) -> Vec<(String, ratatui::style::Style)> {
    let mut line = vec![(if value.is_finite() { format!("{} {}", number(value), clean(unit)).trim_end().to_owned() } else { "? not known".into() }, bold(TEXT))];
    if let Some(limit) = limit.filter(|l| l.is_finite()) {
        line.push((format!("   limit {}", number(limit)), fg(GRAY)));
        if value > limit {
            line.push(("  ! over the limit".into(), bold(ATTENTION)));
        }
    }
    line
}

fn more(rows: &mut Rows, n: usize) {
    if n > 0 {
        rows.text(&format!("and {n} more"), fg(MUTED));
    }
}

fn body(app: &App, page: &FactoryPage, tile: &TileView, rows: &mut Rows) {
    let room = rows.width.saturating_sub(2) as usize;
    match &tile.body {
        TileBody::Number { value, unit, limit, text } => {
            rows.line(measure(*value, unit, *limit));
            if !text.is_empty() {
                rows.text(text, fg(GRAY));
            }
        }
        TileBody::Graph { values, unit, limit } => match values.iter().rev().find(|v| v.is_finite()) {
            Some(last) => {
                rows.line(measure(*last, unit, *limit));
                rows.line(vec![(spark(values, room), fg(TEXT))]);
            }
            None => rows.text("? no numbers", bold(ATTENTION)),
        },
        TileBody::Table { head, rows: lines, total } => table(rows, head, lines, *total, room),
        TileBody::List { lines, total } => {
            for (i, line) in lines.iter().take(LINES).enumerate() {
                let (glyph, tone) = match line.state {
                    LineState::Plain => ("·", Tone::Plain),
                    LineState::Ok => ("✓", Tone::Good),
                    LineState::Late => ("◔", Tone::Needs),
                    LineState::Bad => ("✗", Tone::Wrong),
                    LineState::Open => ("○", Tone::Plain),
                    LineState::Unknown => ("?", Tone::Plain),
                };
                rows.item(Item { id: format!("{}:{i}", tile.id), glyph, tone, text: line.text.clone(), right: line.right.clone(), ..Item::default() });
            }
            more(rows, (*total as usize).max(lines.len()) - lines.len().min(LINES));
        }
        TileBody::Progress { done, of, text } => {
            if done.is_finite() && of.is_finite() && *of > 0.0 {
                let cells = room.saturating_sub(24).clamp(5, 30);
                let full = ((done / of).clamp(0.0, 1.0) * cells as f64).round() as usize;
                rows.line(vec![(format!("{}{}  ", "▇".repeat(full), "░".repeat(cells - full)), fg(GRAY)), (format!("{} of {}", number(*done), number(*of)), bold(TEXT))]);
            } else {
                rows.text("? not known", bold(ATTENTION));
            }
            if !text.is_empty() {
                rows.text(text, fg(GRAY));
            }
        }
        TileBody::Text { markdown } => {
            let content = Content { id: String::new(), format: Format::Markdown, body: markdown.clone() };
            text_lines(rows, &crate::richtext::layout(&crate::reports::blocks(&content), room));
        }
        TileBody::Pictures { items } => {
            let top = rows.len();
            for p in items {
                let title = if p.title.is_empty() { &p.path } else { &p.title };
                rows.text(&format!("▣ {}", clean(title)), bold(TEXT));
                for line in p.text.lines().flat_map(|l| wrap(&clean(l), room)).take(6) {
                    rows.line(vec![(line, fg(GRAY))]);
                }
                if !p.path.is_empty() {
                    rows.text(&p.path, fg(MUTED));
                }
            }
            if pages::web(app) {
                room_for_page(rows, top);
            }
        }
        // The words and the buttons are the ask's own, never the file's.
        TileBody::Ask { id } => match page.needs.iter().find(|n| n.id == *id) {
            Some(need) => rows.item(needs::line(app, need, rows.width)),
            None => rows.text("This question is not open.", fg(GRAY)),
        },
        TileBody::Page => html(app, page, tile, rows),
        TileBody::None if tile.kind == TileKind::Unknown => rows.text("? This version does not know this kind of tile.", bold(ATTENTION)),
        TileBody::None => rows.text("Nothing yet.", fg(GRAY)),
        TileBody::Unknown => rows.text("? This version does not know this kind of tile.", bold(ATTENTION)),
    }
}

/// An HTML page as text; in the window its web view lies over it while the
/// tile is selected.
fn html(app: &App, page: &FactoryPage, tile: &TileView, rows: &mut Rows) {
    let top = rows.len();
    match pages::document(app, page, tile) {
        Some(d) if !d.error.is_empty() => rows.text(&format!("! {}", clean(&d.error)), bold(ATTENTION)),
        Some(d) if !d.text.is_empty() => {
            let width = rows.width.saturating_sub(2) as usize;
            text_lines(rows, &crate::richtext::layout(&d.text, width));
        }
        Some(d) if !d.loading => rows.text("An empty page.", fg(GRAY)),
        Some(_) => rows.text("The page is on its way.", fg(GRAY)),
        None => rows.text("An HTML page of the factory.", fg(GRAY)),
    }
    if pages::web(app) {
        room_for_page(rows, top);
        rows.text("Select this tile to see its page.", fg(MUTED));
    }
}

/// Empty lines, so that the web view covers nothing else.
fn room_for_page(rows: &mut Rows, top: usize) {
    while rows.len() < top + pages::ROWS {
        rows.line(Vec::new());
    }
}

/// Laid out text, cut.
pub(crate) fn text_lines(rows: &mut Rows, lines: &[crate::richtext::Line]) {
    for line in lines.iter().take(TEXT_LINES) {
        rows.line(vec![(line.text(), fg(TEXT))]);
    }
    if lines.len() > TEXT_LINES {
        rows.text(&format!("and {} more lines", lines.len() - TEXT_LINES), fg(MUTED));
    }
}

fn table(rows: &mut Rows, head: &[String], lines: &[Vec<String>], total: u32, room: usize) {
    let columns = head.len().max(lines.iter().map(Vec::len).max().unwrap_or(0));
    if columns == 0 {
        return rows.text("Nothing yet.", fg(GRAY));
    }
    let shown = &lines[..lines.len().min(LINES)];
    let cell = |row: &[String], c: usize| row.get(c).map(|t| clean(t)).unwrap_or_default();
    let mut widths: Vec<usize> = (0..columns).map(|c| std::iter::once(head).chain(shown.iter().map(Vec::as_slice)).map(|r| text_width(&cell(r, c))).max().unwrap_or(0)).collect();
    // The widest column gives room until all of them fit.
    while widths.iter().sum::<usize>() + 2 * (columns - 1) > room {
        let Some(widest) = widths.iter_mut().max_by_key(|w| **w).filter(|w| **w > 3) else { break };
        *widest -= 1;
    }
    let line = |row: &[String]| {
        (0..columns)
            .map(|c| {
                let text = truncate(&cell(row, c), widths[c]);
                format!("{text}{}", " ".repeat(widths[c].saturating_sub(text_width(&text))))
            })
            .collect::<Vec<_>>()
            .join("  ")
    };
    rows.line(vec![(line(head), bold(GRAY))]);
    for row in shown {
        rows.line(vec![(line(row), fg(TEXT))]);
    }
    more(rows, (total as usize).max(lines.len()) - shown.len());
}
