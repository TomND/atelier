//! `atelier intake add` hands a message of a chat to the intake, and
//! `atelier source list` shows the connected sources. Connecting a source,
//! using a ticket, accepting and closing are a person's, in a window: no
//! command does them.

use std::path::Path;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::prs_cli::ask;
use crate::service::sources::{clean, clean_line, clean_link, stored_lines};

/// The bus event of a message (handled by the service, never routed to agents).
pub const REQUEST: &str = "canvas.intake";
/// Longest text of a message (bytes).
pub const MAX_WORDS: usize = 4 * 1024 - 3;

/// Longest name of a chat (characters).
pub const MAX_CHAT: usize = 40;

/// One message of a chat, as the program that read it hands it over.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Message {
    /// The chat's name.
    pub source: String,
    /// The message's id there: the same id, words and sender are the same message.
    pub id: String,
    pub person: String,
    /// The web address of the message.
    pub link: String,
    pub text: String,
    /// The exact id of the sender's account there (not the name it shows).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub account: String,
    /// The board for its request, as a person writes it (empty: the board of
    /// the connected chat, or of the one factory that names the account).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub board: String,
    /// The owner is here and waits for it (only for an account with `may: [live]`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
}

impl Message {
    /// Its texts made safe; `Err`: what is missing.
    pub fn checked(&self) -> Result<Message, String> {
        let message = Message { source: clean_line(&self.source, MAX_CHAT), id: clean_line(&self.id, 200), person: clean_line(&self.person, 100), link: clean_link(&self.link), text: clean(&self.text, MAX_WORDS).trim().to_owned(), account: canvas_model::todos::account_id(&self.account).unwrap_or_default(), board: clean_line(&self.board, 80), live: self.live };
        for (name, value) in [("--source NAME", &message.source), ("--id MESSAGE-ID", &message.id), ("--person NAME", &message.person)] {
            if value.is_empty() {
                return Err(format!("a message needs {name}"));
            }
        }
        if message.account != self.account.trim() {
            return Err("--account is the id that the chat gives to the sender's account, not a name".into());
        }
        if message.id != self.id.trim() {
            return Err("the id of a message is one short line".into());
        }
        if message.link.is_empty() {
            return Err("a message needs --link with its web address (https://…)".into());
        }
        if message.text.is_empty() {
            return Err("the message has no text".into());
        }
        Ok(message)
    }
}

/// `intake add`: what became of the message.
pub fn add(home: &Path, message: &Message) -> Result<String> {
    let message = message.checked().map_err(|e| anyhow::anyhow!(e))?;
    match ask(home, REQUEST, serde_json::to_value(&message)?)? {
        Some(answer) if answer.ok => Ok(answer.message),
        Some(answer) => bail!("Atelier refused: {}", answer.message),
        None => Ok("Atelier is not running; the message waits until it does.".into()),
    }
}

/// `source list [--format json]`: the open canvas's sources, from the store.
pub fn list(home: &Path, json: bool) -> Result<String> {
    let canvas = crate::cli::routing(home).canvas;
    if !crate::doc::valid_canvas_id(&canvas) {
        bail!("no canvas with an id is open in Atelier (open it with an up-to-date client)");
    }
    let now = crate::paths::now_ms();
    let lines = stored_lines(home, &canvas, now);
    if json {
        return Ok(serde_json::to_string_pretty(&serde_json::json!({ "schemaVersion": 1, "kind": "sources", "sources": lines }))?);
    }
    if lines.is_empty() {
        return Ok("No source is connected to this canvas.".into());
    }
    let mut out = Vec::new();
    for line in lines {
        if line.chat {
            let last = line.last_ms.map_or("no message came yet".to_owned(), |ms| format!("last message {} ago", crate::paths::format_age(ms, now)));
            out.push(format!("{} {}  chat  {last}", line.state.glyph(), line.name));
            continue;
        }
        let checked = line.last_ms.map_or("not checked yet".to_owned(), |ms| format!("checked {} ago", crate::paths::format_age(ms, now)));
        out.push(format!("{} {}  {}  {}", line.state.glyph(), line.name, line.state.word(), if line.next_ms.is_some() || line.last_ms.is_some() { checked } else { String::new() }).trim_end().to_owned());
        out.push(format!("    {} {} · {}, {} in use{} · send back {} · sort {}", line.kind, line.config.target, line.open_words(), line.linked, if line.missing > 0 { format!(", {} missing", line.missing) } else { String::new() }, if line.config.write_back { "on" } else { "off" }, if line.config.sort { "on" } else { "off" }));
        if !line.error.is_empty() {
            out.push(format!("    {}", line.error));
        }
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> Message {
        Message { source: "Team chat".into(), id: "m-1".into(), person: "Ana".into(), link: "https://chat.example.org/m/1".into(), text: "Please paint it blue".into(), ..Default::default() }
    }

    #[test]
    fn a_message_without_a_link_is_refused_by_the_command() {
        for link in ["", "javascript:x", "file:///x", "C:\\x", "https://"] {
            assert!(Message { link: link.into(), ..message() }.checked().unwrap_err().contains("--link"), "{link:?}");
        }
        for bad in [Message { source: " ".into(), ..message() }, Message { id: String::new(), ..message() }, Message { id: "x".repeat(201), ..message() }, Message { id: "a\nb".into(), ..message() }, Message { person: "\u{202e}".into(), ..message() }, Message { text: "\n \n".into(), ..message() }, Message { account: "Ana Silva".into(), ..message() }] {
            assert!(bad.checked().is_err(), "{bad:?}");
        }
        let clean = Message { text: format!("--flag\u{1b}[2J{}", "é".repeat(1 << 19)), ..message() }.checked().unwrap();
        assert!(clean.text.starts_with("--flag[2J") && clean.text.len() <= 4 * 1024);
    }

    #[test]
    fn a_service_that_is_down_gets_it_later() {
        let home = std::env::temp_dir().join(format!("cc-intake-{}", uuid::Uuid::new_v4()));
        assert!(add(&home, &message()).unwrap().contains("Atelier is not running; the message waits"));
        let files: Vec<_> = std::fs::read_dir(crate::bus::inbox_dir(&home)).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        let event: crate::bus::Event = serde_json::from_slice(&std::fs::read(files[0].path()).unwrap()).unwrap();
        assert_eq!((event.kind.as_str(), serde_json::from_value::<Message>(event.data).unwrap()), (REQUEST, message()));
        assert!(list(&home, false).is_err(), "no canvas");
        let _ = std::fs::remove_dir_all(home);
    }
}
