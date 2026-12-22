//! Tiles: a small data file of the factory becomes a small body for the page
//! (design §10). Pure: the service reads the bytes, this says what they show,
//! or in one sentence why they show nothing.
//!
//! The newest numbers and lines stay when a file has more than fits; a table
//! and a list say how many there are.

use serde_json::Value;

use super::{LineState, ListLine, Picture, TileBody, TileKind};
use crate::reports::clean_line;

/// Largest data file of a tile.
pub const MAX_TILE_BYTES: u64 = 1 << 20;
pub const MAX_NUMBERS: usize = 200;
pub const MAX_ROWS: usize = 50;
pub const MAX_COLUMNS: usize = 8;
/// Characters of a table's cell.
pub const MAX_CELL: usize = 80;
pub const MAX_LINES: usize = 50;
pub const MAX_TEXT: usize = 4_000;
pub const MAX_PICTURES: usize = 12;

/// The body of a tile of `kind` from its file (`name`: CSV and JSON are told
/// apart by it). The error names the problem in one sentence, for people.
pub fn body(kind: TileKind, name: &str, bytes: &[u8]) -> Result<TileBody, String> {
    if bytes.len() as u64 > MAX_TILE_BYTES {
        return Err("The file is larger than 1 MiB.".into());
    }
    if kind == TileKind::Html {
        // The window reads the page itself.
        return Ok(TileBody::Page);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "The file is not UTF-8 text.".to_owned())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err("The file is empty.".into());
    }
    let csv = name.to_ascii_lowercase().ends_with(".csv");
    match kind {
        TileKind::Number => number(&json(text)?),
        TileKind::Graph if csv => graph_csv(text),
        TileKind::Graph => graph(&json(text)?),
        TileKind::Table if csv => table_csv(text),
        TileKind::Table => table(&json(text)?),
        TileKind::List => list(text),
        TileKind::Progress => progress(&json(text)?),
        TileKind::Text => Ok(TileBody::Text { markdown: cut(text, MAX_TEXT) }),
        TileKind::Gallery => gallery(&json(text)?),
        TileKind::Compare => compare(&json(text)?),
        TileKind::Answers => match json(text)?.get("ask").and_then(Value::as_str).map(str::trim) {
            Some(id) if !id.is_empty() => Ok(TileBody::Ask { id: clean_line(id, MAX_CELL) }),
            _ => Err("\"ask\" is missing: the id of a question.".into()),
        },
        TileKind::Html => Ok(TileBody::Page),
        TileKind::Unknown => Err("This version does not know this kind of tile.".into()),
    }
}

/// The id of each tile of a factory file, in its order: made from its title,
/// so a pinned tile stays pinned when another one is added above it.
pub fn ids(tiles: &[super::TileSpec]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tile in tiles {
        let name = if tile.title.trim().is_empty() { &tile.data } else { &tile.title };
        let mut id = String::new();
        for c in name.chars().take(60) {
            if c.is_alphanumeric() {
                id.extend(c.to_lowercase());
            } else if !id.is_empty() && !id.ends_with('-') {
                id.push('-');
            }
        }
        let id = Some(id.trim_end_matches('-').to_owned()).filter(|i| !i.is_empty()).unwrap_or_else(|| "tile".into());
        let mut unique = id.clone();
        for n in 2.. {
            if !out.contains(&unique) {
                break;
            }
            unique = format!("{id}-{n}");
        }
        out.push(unique);
    }
    out
}

fn json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| format!("It is not JSON (line {}).", e.line()))
}

fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// A text of a cell: one line.
fn cell(text: &str) -> String {
    clean_line(text, MAX_CELL)
}

fn field(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).map(cell).unwrap_or_default()
}

/// A number, also when it is written as text.
fn num(value: Option<&Value>) -> Option<f64> {
    let n = match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    n.filter(|n| n.is_finite())
}

fn number(v: &Value) -> Result<TileBody, String> {
    let value = num(v.get("value")).ok_or("\"value\" is missing or is not a number.")?;
    Ok(TileBody::Number { value, unit: field(v, "unit"), limit: num(v.get("limit")), text: field(v, "text") })
}

/// The last ones stay.
fn newest<T>(mut all: Vec<T>, most: usize) -> Vec<T> {
    if all.len() > most {
        all.drain(..all.len() - most);
    }
    all
}

fn graph(v: &Value) -> Result<TileBody, String> {
    let list = v.get("values").and_then(Value::as_array).ok_or("\"values\" is missing: a list of numbers.")?;
    let values: Vec<f64> = list.iter().filter_map(|n| num(Some(n))).collect();
    if values.is_empty() {
        return Err("\"values\" has no number.".into());
    }
    Ok(TileBody::Graph { values: newest(values, MAX_NUMBERS), unit: field(v, "unit"), limit: num(v.get("limit")) })
}

fn graph_csv(text: &str) -> Result<TileBody, String> {
    let rows = csv(text);
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    // The last column that holds numbers.
    for column in (0..width).rev() {
        let values: Vec<f64> = rows.iter().filter_map(|r| r.get(column)?.trim().parse::<f64>().ok()).filter(|n| n.is_finite()).collect();
        if !values.is_empty() {
            return Ok(TileBody::Graph { values: newest(values, MAX_NUMBERS), unit: String::new(), limit: None });
        }
    }
    Err("No column has numbers.".into())
}

fn table_csv(text: &str) -> Result<TileBody, String> {
    let mut rows = csv(text).into_iter().map(|r| r.iter().take(MAX_COLUMNS).map(|c| cell(c)).collect::<Vec<_>>());
    let head = rows.next().ok_or("The file has no line.")?;
    let rows: Vec<_> = rows.collect();
    let total = rows.len() as u32;
    Ok(TileBody::Table { head, rows: rows.into_iter().take(MAX_ROWS).collect(), total })
}

fn table(v: &Value) -> Result<TileBody, String> {
    let list = v.as_array().ok_or("It is not a list of objects.")?;
    let mut head: Vec<String> = Vec::new();
    for row in list.iter().take(MAX_ROWS) {
        for key in row.as_object().ok_or("It is not a list of objects.")?.keys() {
            if head.len() < MAX_COLUMNS && !head.contains(key) {
                head.push(key.clone());
            }
        }
    }
    if head.is_empty() {
        return Err("The list is empty.".into());
    }
    let word = |v: Option<&Value>| match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => cell(s),
        Some(other) => cell(&other.to_string()),
    };
    let rows = list.iter().take(MAX_ROWS).map(|r| head.iter().map(|k| word(r.get(k))).collect()).collect();
    Ok(TileBody::Table { rows, total: list.len() as u32, head: head.iter().map(|h| cell(h)).collect() })
}

fn list(text: &str) -> Result<TileBody, String> {
    let lines: Vec<ListLine> = if text.trim_start().starts_with('[') {
        let v = json(text)?;
        let state = |s: &str| match s {
            "" => LineState::Plain,
            "ok" => LineState::Ok,
            "late" => LineState::Late,
            "bad" => LineState::Bad,
            "open" => LineState::Open,
            _ => LineState::Unknown,
        };
        let line = |v: &Value| match v {
            Value::String(s) => ListLine { state: LineState::Plain, text: clean_line(s, 200), right: String::new() },
            _ => ListLine { state: state(&field(v, "state")), text: v.get("text").and_then(Value::as_str).map(|s| clean_line(s, 200)).unwrap_or_default(), right: field(v, "right") },
        };
        v.as_array().into_iter().flatten().map(line).collect()
    } else {
        text.lines().filter(|l| !l.trim().is_empty()).map(|l| ListLine { state: LineState::Plain, text: clean_line(l, 200), right: String::new() }).collect()
    };
    if lines.is_empty() {
        return Err("The list is empty.".into());
    }
    let total = lines.len() as u32;
    Ok(TileBody::List { lines: lines.into_iter().take(MAX_LINES).collect(), total })
}

fn progress(v: &Value) -> Result<TileBody, String> {
    let done = num(v.get("done")).ok_or("\"done\" is missing or is not a number.")?;
    let of = num(v.get("of")).filter(|n| *n > 0.0).ok_or("\"of\" is missing or is not more than 0.")?;
    Ok(TileBody::Progress { done, of, text: field(v, "text") })
}

fn picture(v: &Value) -> Picture {
    let path = v.get("path").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    Picture { path, title: field(v, "title"), text: v.get("text").and_then(Value::as_str).map(|t| cut(t, MAX_TEXT / 2)).unwrap_or_default() }
}

fn gallery(v: &Value) -> Result<TileBody, String> {
    let items: Vec<Picture> = v.as_array().ok_or("It is not a list of pictures.")?.iter().map(picture).filter(|p| !p.path.is_empty()).collect();
    if items.is_empty() {
        return Err("No picture has a \"path\".".into());
    }
    Ok(TileBody::Pictures { items: newest(items, MAX_PICTURES) })
}

fn compare(v: &Value) -> Result<TileBody, String> {
    let side = |key: &str| {
        let side = v.get(key).map(picture).filter(|p| !p.path.is_empty() || !p.text.is_empty())?;
        Some(Picture { title: if side.title.is_empty() { key.to_owned() } else { side.title.clone() }, ..side })
    };
    match (side("before"), side("after")) {
        (Some(before), Some(after)) => Ok(TileBody::Pictures { items: vec![before, after] }),
        (None, _) => Err("\"before\" is missing: a \"path\" or a \"text\".".into()),
        _ => Err("\"after\" is missing: a \"path\" or a \"text\".".into()),
    }
}

/// CSV with quotes; `;` separates when the first line has more of them than
/// of `,`. Empty lines are left out.
fn csv(text: &str) -> Vec<Vec<String>> {
    let first = text.lines().next().unwrap_or_default();
    let separator = if first.matches(';').count() > first.matches(',').count() { ';' } else { ',' };
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted || cell.is_empty() => quoted = !quoted,
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c if c == separator && !quoted => row.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
    }
    row.push(cell);
    rows.push(row);
    rows.retain(|r| r.iter().any(|c| !c.trim().is_empty()));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_data_is_an_error_in_the_tile() {
        let of = |kind, name: &str, bytes: &[u8]| body(kind, name, bytes).unwrap_err();
        assert_eq!(of(TileKind::Graph, "a.csv", b" \n"), "The file is empty.");
        assert_eq!(of(TileKind::Number, "a.json", b"{\"value\":\n 2"), "It is not JSON (line 2).");
        assert_eq!(of(TileKind::Graph, "a.csv", b"day,name\nmon,x\n"), "No column has numbers.");
        assert_eq!(of(TileKind::Text, "a.md", &[0xff, 0xfe, 0x41]), "The file is not UTF-8 text.");
        assert_eq!(of(TileKind::List, "a.txt", &vec![b'a'; MAX_TILE_BYTES as usize + 1]), "The file is larger than 1 MiB.");
        assert_eq!(of(TileKind::Number, "a.json", b"{\"value\": \"fast\"}"), "\"value\" is missing or is not a number.");
        assert_eq!(of(TileKind::Progress, "a.json", b"{\"done\": 1, \"of\": 0}"), "\"of\" is missing or is not more than 0.");
        assert_eq!(of(TileKind::Compare, "a.json", b"{\"before\": {\"text\": \"x\"}}"), "\"after\" is missing: a \"path\" or a \"text\".");
        assert_eq!(of(TileKind::Answers, "a.json", b"{}"), "\"ask\" is missing: the id of a question.");
        assert!(body(TileKind::Unknown, "a", b"x").is_err());
    }

    #[test]
    fn limits_keep_the_newest() {
        let csv: String = (0..10_000).map(|i| format!("day {i},{i}\n")).collect();
        let TileBody::Graph { values, .. } = body(TileKind::Graph, "a.csv", csv.as_bytes()).unwrap() else { panic!() };
        assert_eq!((values.len(), values[0], values[199]), (200, 9_800.0, 9_999.0));
        let TileBody::Table { head, rows, total } = body(TileKind::Table, "a.CSV", csv.as_bytes()).unwrap() else { panic!() };
        assert_eq!((head.len(), rows.len(), total), (2, MAX_ROWS, 9_999));
        let TileBody::Text { markdown } = body(TileKind::Text, "a.md", "é".repeat(5_000).as_bytes()).unwrap() else { panic!() };
        assert_eq!(markdown.chars().count(), MAX_TEXT + 1);
    }

    #[test]
    fn csv_has_quotes_and_two_separators() {
        assert_eq!(csv("a;b\r\n\"x;\"\"y\"\"\";2,5\r\n\r\n"), [["a", "b"], ["x;\"y\"", "2,5"]]);
        assert_eq!(csv("a,\"two\nlines\""), [["a", "two\nlines"]]);
    }

    #[test]
    fn every_kind_reads_its_example() {
        let of = |kind, name: &str, text: &str| body(kind, name, text.as_bytes()).unwrap();
        assert_eq!(of(TileKind::Number, "n.json", r#"{"value": 25.4, "unit": "ms", "limit": 28, "text": "last night"}"#), TileBody::Number { value: 25.4, unit: "ms".into(), limit: Some(28.0), text: "last night".into() });
        assert_eq!(of(TileKind::Graph, "g.json", r#"{"values": [1, null, 2], "unit": "s"}"#), TileBody::Graph { values: vec![1.0, 2.0], unit: "s".into(), limit: None });
        assert_eq!(of(TileKind::Table, "t.json", r#"[{"a": 1}, {"a": "x", "b": true}]"#), TileBody::Table { head: vec!["a".into(), "b".into()], rows: vec![vec!["1".into(), String::new()], vec!["x".into(), "true".into()]], total: 2 });
        let TileBody::List { lines, total: 2 } = of(TileKind::List, "l.json", r#"[{"state": "bad", "text": "A", "right": "1h"}, "B"]"#) else { panic!() };
        assert_eq!((lines[0].state, lines[1].text.as_str()), (LineState::Bad, "B"));
        assert_eq!(of(TileKind::Answers, "a.json", r#"{"ask": "ask-7"}"#), TileBody::Ask { id: "ask-7".into() });
        let TileBody::Pictures { items } = of(TileKind::Compare, "c.json", r#"{"before": {"text": "old"}, "after": {"path": "new.png"}}"#) else { panic!() };
        assert_eq!((items[0].title.as_str(), items[1].path.as_str()), ("before", "new.png"));
        assert_eq!(of(TileKind::Html, "p.html", ""), TileBody::Page);
    }

    #[test]
    fn every_tile_has_its_own_id() {
        let tile = |title: &str| super::super::TileSpec { title: title.into(), ..Default::default() };
        assert_eq!(super::ids(&[tile("Frame time"), tile("Frame, time!"), tile("")]), ["frame-time", "frame-time-2", "tile"]);
    }
}
