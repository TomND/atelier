//! YAML with line numbers: every value and every key knows its line, so a
//! finding can name it. Less than YAML on purpose: no aliases, one document,
//! no key twice.

use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::TScalarStyle;

use crate::works::{Finding, FindingLevel};

/// The deepest nesting of lists and blocks.
pub const MAX_DEPTH: usize = 32;
/// The most keys of one block.
const MAX_KEYS: usize = 1_000;

/// A value and its line (from 1).
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub line: u32,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Scalar { text: String, quoted: bool },
    List(Vec<Node>),
    /// Key, the key's line, value; in the order of the text.
    Map(Vec<(String, u32, Node)>),
}

pub(crate) fn error(line: u32, text: impl Into<String>) -> Finding {
    Finding { level: FindingLevel::Error, line, text: text.into() }
}

pub(crate) fn warning(line: u32, text: impl Into<String>) -> Finding {
    Finding { level: FindingLevel::Warning, line, text: text.into() }
}

/// A list or block that is not closed yet.
enum Open {
    List(u32, Vec<Node>),
    /// With the key that waits for its value.
    Map(u32, Vec<(String, u32, Node)>, Option<(String, u32)>),
}

/// The one document of `text`. The parser is asked for one event after the
/// other (its own loader calls itself for each level).
pub fn parse(text: &str) -> Result<Node, Finding> {
    let mut parser = Parser::new_from_str(text);
    let mut stack: Vec<Open> = Vec::new();
    let mut root: Option<Node> = None;
    let mut documents = 0;
    loop {
        let (event, mark) = parser.next_token().map_err(|e| error(e.marker().line().max(1) as u32, format!("this is not YAML: {}", e.info())))?;
        let line = mark.line().max(1) as u32;
        let node = match event {
            Event::StreamEnd => break,
            Event::DocumentStart => {
                documents += 1;
                if documents > 1 {
                    return Err(error(line, "a second document (`---`): a factory has one"));
                }
                continue;
            }
            Event::Alias(_) => return Err(error(line, "`*name` (an alias) is not possible here: write the value again")),
            Event::Scalar(text, style, ..) => {
                let quoted = !matches!(style, TScalarStyle::Plain);
                let null = !quoted && matches!(text.as_str(), "" | "~" | "null" | "Null" | "NULL");
                Node { line, value: if null { Value::Null } else { Value::Scalar { text, quoted } } }
            }
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                if stack.len() >= MAX_DEPTH {
                    return Err(error(line, format!("more than {MAX_DEPTH} levels deep")));
                }
                stack.push(if matches!(event, Event::SequenceStart(..)) { Open::List(line, Vec::new()) } else { Open::Map(line, Vec::new(), None) });
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => match stack.pop() {
                Some(Open::List(line, items)) => Node { line, value: Value::List(items) },
                Some(Open::Map(line, entries, _)) => Node { line, value: Value::Map(entries) },
                None => return Err(error(line, "this is not YAML")),
            },
            Event::Nothing | Event::StreamStart | Event::DocumentEnd => continue,
        };
        match stack.last_mut() {
            None => root = Some(node),
            Some(Open::List(_, items)) => items.push(node),
            Some(Open::Map(_, entries, key)) => match key.take() {
                Some((name, line)) => entries.push((name, line, node)),
                None => {
                    let name = match node.value {
                        Value::Scalar { text, .. } => text,
                        _ => return Err(error(node.line, "a key must be a text")),
                    };
                    if entries.iter().any(|(k, ..)| *k == name) {
                        return Err(error(node.line, format!("`{}` is here two times", super::cut(&name, 60))));
                    }
                    if entries.len() >= MAX_KEYS {
                        return Err(error(node.line, format!("more than {MAX_KEYS} keys in one block")));
                    }
                    *key = Some((name, node.line));
                }
            },
        }
    }
    Ok(root.unwrap_or(Node { line: 1, value: Value::Null }))
}
