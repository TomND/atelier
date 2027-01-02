//! Asks: a question only a person answers (design §9).

use serde::{Deserialize, Serialize};

use crate::todos::Proof;

/// Longest title of an ask (characters).
pub const MAX_ASK_TITLE: usize = 120;
/// Longest reason (characters).
pub const MAX_ASK_REASON: usize = 600;
pub const MAX_ASK_CHOICES: usize = 4;

words! {
    pub enum AskKind {
        /// Which one?
        Decide,
        /// Yes or no.
        Approve,
        /// Something only the person can do.
        Do,
    }

    /// A hard limit that a yes opens. `Unknown` (nobody can say what it is,
    /// or a newer version can) is as serious as the others.
    pub enum Stake {
        Money,
        /// It publishes, pushes or merges something.
        Publish,
        Delete,
        Rights,
        Rules,
        /// It changes something outside the factory's folder.
        Outside,
    }
}

data! {
    /// A new ask. Texts are empty when not set.
    pub struct NewAsk {
        /// An open ask with an equal key is the same ask (its `times` grows);
        /// empty: always a new one.
        pub key: String,
        pub kind: AskKind,
        pub title: String,
        pub reason: String,
        pub choices: Vec<String>,
        /// An index of `choices` (from 0).
        pub recommended: Option<u8>,
        /// What happens with no answer.
        pub no_answer: String,
        /// The choice the factory may take itself, and how long after it
        /// asked (0: never); set by the asker, both or none.
        pub default_choice: Option<u8>,
        pub default_after_ms: u64,
        /// The answer can be undone.
        pub undo: bool,
        /// What it belongs to: a goal, a todo, a round (ids).
        pub goal: String,
        pub todo: String,
        pub round: String,
        /// What else it is about (free text).
        pub about: String,
        /// The hard limits that a yes opens, without repeats; empty: none is
        /// known. The Keeper adds those that it sees; an asker can only add.
        pub stakes: Vec<Stake>,
        /// What shows the result that it is about.
        pub proof: Vec<Proof>,
        /// The last choice also grants a standing approval for exactly this
        /// action. Only the Keeper can offer it.
        pub always: Option<super::keeper::standing::StandingAction>,
        /// Keeper-only reason for a one-use start answered in the same write.
        pub start_rule: String,
    }

    pub struct AskAnswer {
        /// An index of the ask's choices.
        pub choice: Option<u8>,
        pub text: String,
        pub by: String,
        pub at_ms: u64,
        /// The factory took the default: no person answered.
        pub taken: bool,
    }
}

/// A stored ask.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ask {
    pub id: String,
    /// Another one when its text changes, and never one of another question: an
    /// answer names the question and the text that it is for.
    pub rev: u64,
    #[serde(flatten)]
    pub new: NewAsk,
    /// Who asked (the service says it, never the asker).
    pub by: String,
    pub at_ms: u64,
    /// How often it was asked.
    pub times: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<AskAnswer>,
    /// The asker took it back.
    #[serde(skip_serializing_if = "super::is_default")]
    pub withdrawn: bool,
    /// What the person asked back, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub back: Vec<AskBack>,
}

/// A question of the person about an ask, and what an agent said to it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AskBack {
    pub text: String,
    pub at_ms: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub answer: String,
    #[serde(skip_serializing_if = "super::is_default")]
    pub answered_ms: u64,
}

/// Presentation only: keep the original text for revision and approval checks.
pub fn need_text(mut text: &str) -> String {
    let mut out = String::new();
    while let Some(at) = text.find(['<', '{', '[']) {
        out.push_str(&text[..at]);
        text = &text[at..];
        if text.starts_with("<!--") {
            let Some((_, rest)) = text.split_once("-->") else { break };
            text = rest;
        } else if (text.starts_with('{') && text[1..].trim_start().starts_with(['"', '}']))
            || (text.starts_with('[') && (text[1..].trim_start().starts_with(['{', '"', ']'])
                || serde_json::Deserializer::from_str(text).into_iter::<Vec<serde::de::IgnoredAny>>().next().is_some_and(|v| v.is_ok_and(|items| items.len() > 1))))
        {
            let mut stream = serde_json::Deserializer::from_str(text).into_iter::<serde::de::IgnoredAny>();
            if !matches!(stream.next(), Some(Ok(_))) { break; }
            text = &text[stream.byte_offset()..];
        } else {
            out.push(text.as_bytes()[0] as char);
            text = &text[1..];
            continue;
        }
        out.push(' ');
    }
    if !text.starts_with(['<', '{', '[']) { out.push_str(text); }
    let plain = out.lines().map(|line| line.split_ascii_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n");
    crate::reports::show_hidden(plain.trim_ascii())
}

#[test]
fn need_text_hides_import_metadata_even_when_cut_short() {
    assert_eq!(need_text("A <!-- old task: {\n\"title\":1} --> B <!-- the brief -->"), "A B");
    assert_eq!(need_text("Check {\"list\":[{\"a\":\"}\"}]} now"), "Check now");
    assert_eq!(need_text("First <!-- unfinished"), "First");
    assert_eq!(need_text("Why?\n{\"raw\": 123"), "Why?");
    assert_eq!(need_text("[Review](https://example.org)"), "[Review](https://example.org)");
    assert_eq!(need_text("Count [1,2,3] here"), "Count here");
    assert_eq!(need_text("[1] Build"), "[1] Build");
    assert_eq!(need_text("A [[note]] is useful"), "A [[note]] is useful");
}

impl NewAsk {
    /// Whether it can be shown as it is; refusals say what to change.
    pub fn validate(&self) -> Result<(), String> {
        if self.kind == AskKind::Unknown {
            return Err("an ask needs a kind that this version knows: decide, approve or do".into());
        }
        if self.title.trim().is_empty() {
            return Err("an ask needs a title".into());
        }
        if self.title.chars().count() > MAX_ASK_TITLE {
            return Err(format!("the title is longer than {MAX_ASK_TITLE} characters: put the details in the reason"));
        }
        if self.reason.chars().count() > MAX_ASK_REASON {
            return Err(format!("the reason is longer than {MAX_ASK_REASON} characters: put the details in a note"));
        }
        if self.choices.len() > MAX_ASK_CHOICES {
            return Err(format!("an ask has at most {MAX_ASK_CHOICES} choices, not {}", self.choices.len()));
        }
        if self.recommended.is_some_and(|r| usize::from(r) >= self.choices.len()) {
            return Err("the recommendation is not one of the choices".into());
        }
        if self.default_choice.is_some_and(|d| usize::from(d) >= self.choices.len()) {
            return Err("the default is not one of the choices".into());
        }
        if self.stakes.len() > 8 {
            return Err("name each stake of an ask one time".into());
        }
        if self.default_choice.is_some() && !self.stakes.is_empty() {
            return Err("an ask about money, publishing, deletion, rights or rules has no default: only a person decides it".into());
        }
        if self.default_choice.is_some() != (self.default_after_ms > 0) {
            return Err("a default needs both the choice and the time after which it is taken".into());
        }
        Ok(())
    }
}
