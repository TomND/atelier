//! What a todo is for: goals, requests and steps, their proof and verdict,
//! where an outside ask came from, and what the migration of an old book left
//! open (docs/superpowers/specs/2026-12-21-factory-design.md §3, §4, §6).
//! Types only: the rules are in `ops.rs`.
//!
//! Every enum ends in `Unknown`: a word of a newer version loads as that and
//! the rest of its todo stays readable. (A book of a newer
//! [`VERSION`](super::VERSION) is never written, so the word is not lost.)

use serde::{Deserialize, Serialize};

use super::Actor;

/// Keys kept in [`TodoBook::applied`](super::TodoBook::applied) (the newest).
pub const MAX_APPLIED: usize = 500;

/// Where a todo is in the chain goal, request, step.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// A person's aim: lines of "done when", no parent.
    Goal,
    /// What a person asked for; may have a goal.
    Request,
    /// Work on a goal, a request or another step.
    #[default]
    Step,
    #[serde(other)]
    Unknown,
}

/// Whose words a request holds, when somebody else recorded it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct RequestedBy {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub person: String,
    /// The kind of source (`chat`, `github`, …).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub link: String,
    /// The original words.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub words: String,
    /// Who handed them over to Atelier (a session, a program); empty: Atelier
    /// read them at the source itself.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub via: String,
    /// The account that wrote it, as the source names it ([`account_id`]).
    /// Only the service writes it: a name proves nothing.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub account: String,
    /// The approved file of a factory accepted it at once
    /// ([`TodoBook::accept_by_rule`]); nobody else can write it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub by_rule: bool,
}

/// The exact id of an account at a source; `None`: it cannot be one. Names have
/// spaces and look-alike letters, ids do not.
pub fn account_id(text: &str) -> Option<String> {
    let id = text.trim();
    (id.len() <= 100 && id.chars().any(|c| c.is_ascii_alphanumeric()) && id.chars().all(|c| c.is_ascii_graphic())).then(|| id.to_owned())
}

/// How far a line of "done when" is.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum DoneState {
    #[default]
    Open,
    Partly,
    Proven,
    #[serde(other)]
    Unknown,
}

/// One line of a goal's "done when".
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct DoneLine {
    pub text: String,
    pub state: DoneState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<Proof>,
}

/// What shows that something is done.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Proof {
    /// Open text: `pr`, `test`, `report`, `file`, `link`, …
    pub kind: String,
    pub target: String,
    /// When it was checked, and by whom (`None`: not checked by Atelier).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_by: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum VerdictKind {
    Good,
    NotRight,
    #[serde(other)]
    Unknown,
}

/// A person's judgement of a goal or request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub kind: VerdictKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    #[serde(default)]
    pub by: Actor,
    #[serde(default)]
    pub ms: u64,
}

/// Who decides about a piece of work.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// Nobody is asked: it is counted, with *Undo* or *Log*.
    Do,
    /// The person judges the result.
    Show,
    /// The person is asked first.
    Ask,
    #[serde(other)]
    Unknown,
}

/// What the migration of an old book left for the person to decide.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Migration {
    /// When the book was migrated (the archive's clock starts here).
    pub ms: u64,
    /// The labels the person chose candidates by.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Todos (ids) that may become requests.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub decided: bool,
}

/// The goal, round and loop a note or report belongs to (empty: none).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct WorkRefs {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub round: String,
    #[serde(rename = "loop", skip_serializing_if = "String::is_empty")]
    pub loop_id: String,
}

/// Longest id of a goal, round or loop.
pub const MAX_REF: usize = 120;

impl WorkRefs {
    /// The id of a goal, round or loop as stored: one short line.
    pub fn check(name: &str, id: &str) -> Result<String, String> {
        let id = id.trim();
        if id.chars().count() > MAX_REF || id.contains(char::is_control) {
            return Err(format!("--{name} is one id of at most {MAX_REF} characters"));
        }
        Ok(id.to_owned())
    }

    /// Every id is one ([`WorkRefs::check`]).
    pub fn validate(&self) -> Result<(), String> {
        self.fields().into_iter().try_for_each(|(name, id)| WorkRefs::check(name, id).map(|_| ()))
    }

    /// The front matter's keys with their ids (also the empty ones).
    pub fn fields(&self) -> [(&'static str, &str); 3] {
        [("goal", &self.goal), ("round", &self.round), ("loop", &self.loop_id)]
    }

    /// The front matter of a note that belongs to them.
    pub fn front_matter(&self) -> Vec<(String, String)> {
        self.fields().into_iter().filter(|(_, id)| !id.is_empty()).map(|(name, id)| (name.to_owned(), id.to_owned())).collect()
    }
}

/// The state of a ticket at its source.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TicketState {
    #[default]
    Open,
    Done,
    Declined,
    #[serde(other)]
    Unknown,
}

/// The ticket of a source that a request is linked to.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Origin {
    /// The source's id.
    pub source: String,
    /// The ticket's key there.
    pub key: String,
    /// The state both sides last agreed on.
    pub base: TicketState,
    /// The source's state that the person was asked about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offered: Option<TicketState>,
    /// The source no longer has the ticket.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
    /// The state here was not written to the source yet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub not_sent: bool,
    /// The ticket's lasting id at the source: another ticket under the same
    /// key is not this one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub uid: String,
    /// The ticket's title or text changed after a person accepted it. The
    /// todo keeps the accepted words until a person takes the new ones.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub new_text: bool,
    /// Another message came with the same id, but with other words or from
    /// another sender: one of them can be false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub same_id: bool,
}

/// What the sorting of outside asks suggests (a person decides).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Suggestion {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<String>,
}
