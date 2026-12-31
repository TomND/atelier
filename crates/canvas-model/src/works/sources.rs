//! Sources: connected ticket lists (design §4). The core knows none by name.

use serde::{Deserialize, Serialize};

use super::ask::NewAsk;
pub use crate::todos::{Origin, Suggestion, TicketState};

/// A connected source as it is stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceConfig {
    pub id: String,
    /// Which connection it uses.
    pub kind: String,
    pub name: String,
    /// What it reads there (a repository, a channel).
    pub target: String,
    /// The board its tickets go to.
    pub board: String,
    pub every_secs: u64,
    /// The state and one result comment are written back.
    #[serde(skip_serializing_if = "super::is_default")]
    pub write_back: bool,
    /// Only what changed after this is written back.
    #[serde(skip_serializing_if = "super::is_default")]
    pub write_back_since_ms: u64,
    /// An agent suggests a goal and duplicates.
    #[serde(skip_serializing_if = "super::is_default")]
    pub sort: bool,
}

impl Default for SourceConfig {
    fn default() -> Self {
        SourceConfig {
            id: String::new(),
            kind: String::new(),
            name: String::new(),
            target: String::new(),
            board: String::new(),
            every_secs: 300,
            write_back: false,
            write_back_since_ms: 0,
            sort: false,
        }
    }
}

data! {
    pub struct Ticket {
        /// Its key at the source.
        pub key: String,
        pub url: String,
        pub title: String,
        pub text: String,
        pub author: String,
        pub state: TicketState,
        pub labels: Vec<String>,
        pub updated_ms: u64,
        pub comments: Vec<TicketComment>,
        /// It went to another place (a link).
        pub moved_to: Option<String>,
        /// The source no longer has it.
        pub missing: bool,
        /// The request that uses it.
        pub todo: Option<String>,
        /// Its lasting id at the source (its key can be used again).
        pub uid: String,
        /// Digest of the title and body, even when the list omits the body.
        pub words: String,
    }

    pub struct TicketComment {
        pub id: String,
        pub author: String,
        pub text: String,
        pub ms: u64,
    }

    /// A source as windows see it (`bus::Snapshot::sources`).
    pub struct SourceSummary {
        pub id: String,
        pub name: String,
        pub kind: String,
        pub state: SourceState,
        /// The last good answer, and the next check.
        pub last_ms: Option<u64>,
        pub next_ms: Option<u64>,
        /// Open tickets.
        pub items: usize,
        /// Tickets that a request uses, and those of them that are missing.
        pub linked: usize,
        pub missing: usize,
        pub error: String,
        pub config: SourceConfig,
        /// Its open tickets were never read to the end (or not stored yet): a
        /// list without tickets does not say that it has none.
        pub first_read: bool,
        /// What a person is asked about its tickets (`SourceOp::Answer`).
        pub asks: Vec<NewAsk>,
        /// It is a chat: a program hands its messages over (`atelier intake
        /// add`), nobody asks it. `last_ms`: the last message.
        pub chat: bool,
    }

    /// A connected chat for the window that sets it up (`Request::SourceChat`).
    pub struct ChatView {
        /// The factory whose group has its board (all empty: none, and then no
        /// account can be named), and the factory's file.
        pub group: String,
        pub factory: String,
        pub path: String,
        /// A digest of the file as it was read, for `SourceOp::SetOwners`.
        pub seen: String,
        pub owners: Vec<ChatOwner>,
        /// The file waits for the person's approval.
        pub waits: bool,
        /// Why the accounts cannot be shown or do not count.
        pub problem: String,
    }

    /// An account in a chat that is the person.
    pub struct ChatOwner {
        /// The id that the chat gives to it.
        pub account: String,
        /// Its messages become accepted requests at once.
        pub at_once: bool,
        /// Whether the approved file says so too (only in an answer).
        pub counts: bool,
        pub counts_at_once: bool,
    }
}

/// The origin of the requests of a chat (`todos::Origin::source`). The colon
/// keeps it apart from the ids of sources: a message can never pass for a ticket.
pub fn chat_origin(name: &str) -> String {
    format!("chat:{}", name.to_lowercase())
}

impl SourceSummary {
    /// Its open tickets in words: never "0 open" before the first read ended.
    pub fn open_words(&self) -> String {
        let read = match self.state {
            _ if !self.first_read => return format!("{} open", self.items),
            SourceState::Failed | SourceState::NoAccess | SourceState::SignIn => "not read yet",
            SourceState::Waiting => "first read waits for the limit",
            _ => "first read in progress",
        };
        if self.items > 0 { format!("{} open so far, {read}", self.items) } else { read.to_owned() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    #[default]
    Off,
    New,
    Ok,
    Checking,
    /// The source's rate limit.
    Waiting,
    SignIn,
    NoAccess,
    ReadOnly,
    Failed,
    /// A newer Atelier wrote its store.
    Newer,
    #[serde(other)]
    Unknown,
}

impl SourceState {
    /// Its mark: one cell; states with an equal mark differ in their word.
    pub fn glyph(self) -> &'static str {
        match self {
            SourceState::Off => "Ⅱ",
            SourceState::Waiting => "⋯",
            SourceState::New => "○",
            SourceState::Ok => "✓",
            SourceState::Checking => "◐",
            SourceState::SignIn | SourceState::ReadOnly => "◆",
            SourceState::NoAccess => "✗",
            SourceState::Failed | SourceState::Newer => "!",
            SourceState::Unknown => "?",
        }
    }

    /// For people.
    pub fn word(self) -> &'static str {
        match self {
            SourceState::Off => "off",
            SourceState::New => "new",
            SourceState::Ok => "up to date",
            SourceState::Checking => "checking",
            SourceState::Waiting => "waits for the limit",
            SourceState::SignIn => "sign in",
            SourceState::NoAccess => "no access",
            SourceState::ReadOnly => "read only",
            SourceState::Failed => "failed",
            SourceState::Newer => "update Atelier",
            SourceState::Unknown => "unknown",
        }
    }
}

/// A stale Use opens the ticket for reading, without accepting its new words.
pub const USE_CHANGED: &str = "The ticket changed since you looked. No request was made.";

/// What a window asks of the sources (`{"action": "sources", "request": …, "op": …}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SourceOp {
    Connect { kind: String, name: String, target: String, board: String },
    Remove { source: String },
    SetWriteBack { source: String, on: bool },
    SetSort { source: String, on: bool },
    CheckNow { source: String },
    /// Makes a linked request only for the version shown in the list.
    Use { source: String, key: String, #[serde(default, skip_serializing_if = "String::is_empty")] words: String },
    /// The request takes the ticket's new title and text. `words` is the
    /// digest of what the person saw (`Ticket::words`): other words are refused.
    TakeText { source: String, key: String, words: String },
    /// The request keeps its accepted text; the new one is not offered again.
    KeepText { source: String, key: String, words: String },
    /// Asks the person about the exact text of a result comment with the
    /// request's web links. Without a yes the comment has no link.
    ProposeComment { source: String, key: String },
    /// Writes which accounts of a chat are the person into the file of the
    /// factory. They count after the approval of that file, never before.
    /// `seen`: `ChatView::seen`; another file is not written.
    SetOwners { source: String, seen: String, owners: Vec<ChatOwner> },
    /// Puts a test message of this chat into the intake, as a proposal.
    TestMessage { source: String },
    /// The person's answer to one of `SourceSummary::asks`: `ask` is its key,
    /// which stands for the exact text they saw; `choice` counts from 0.
    Answer { ask: String, choice: u8 },
}
