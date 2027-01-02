//! What a person's window sends about a factory: `ClientMsg::Bus` with
//! `{"action": "works", "request": "<uuid>", "op": …}`. The service answers
//! each request once ([`Msg::Answer`](super::Msg)), to the window that asked;
//! an older service ignores it. A verdict, a proposal and a new goal are todo
//! operations (`todos::TodoOp`), not these.

use serde::{Deserialize, Serialize};

use super::ConnectedTask;

/// The inbox event of `atelier ask` (data: `{"op": "new" | "list" | "show" | "withdraw", …}`).
pub const ASK_REQUEST: &str = "canvas.ask";

words! {
    pub enum LoopAct {
        Run,
        Pause,
        Resume,
        /// It ends for good.
        Retire,
        /// The answer to "Keep it?".
        Keep,
        /// One step more freedom, or one less.
        Up,
        Down,
    }

    /// How much of an agent program's budget the factory uses.
    pub enum BudgetMode {
        Normal,
        /// Everything, until a time.
        Turbo,
        Slow,
        Hold,
    }
}

/// What a line for the factory is. A word this version does not know is
/// refused, not guessed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TellKind {
    /// The person waits for it.
    Live,
    Task,
    Question,
    Rule,
    Chat,
}

/// A button of the factory's controls.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum ControlAct {
    /// Runs finish, nothing new starts.
    Pause,
    Resume,
    StopNow,
    Budget {
        /// The agent program.
        agent: String,
        mode: BudgetMode,
        /// `None`: until it is changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<u64>,
        /// Until the program's own limit resets.
        #[serde(default, skip_serializing_if = "super::is_default")]
        until_reset: bool,
        /// The largest share to use (0 to 1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cap: Option<f32>,
    },
    /// A control of the factory's file.
    Named { id: String },
    /// The person is no longer here: live work ends.
    EndLive,
    EndEmergency,
    /// The person uses a shared resource until then; workers wait.
    Claim { resource: String, until_ms: u64 },
    Release { resource: String },
    /// Reserve all named resources until release and interrupt their current users.
    ClaimNow { resources: Vec<String> },
    /// Acknowledge a finished run recovered outside the saved state.
    CloseAlert { run: String },
}

fn not_said(number: &u32) -> bool {
    *number == 0
}

/// What the person does with a standing approval.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum StandingAct {
    /// Grants it as it was at `rev`. `per_day`: how often it counts in 24
    /// hours, 1 to 50; 0 leaves the number that the question names.
    Grant {
        rev: u64,
        until_ms: u64,
        #[serde(default, skip_serializing_if = "not_said")]
        per_day: u32,
    },
    End,
}

/// What the person does with a todo in the queue.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum QueueAct {
    /// It does not start (`until_ms` `None`: until it is released).
    Hold {
        why: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<u64>,
    },
    Release,
    /// Out of the way for now.
    Aside { why: String },
    First,
    Last,
    /// The queue's limits do not count for it.
    Exempt { on: bool },
}

/// The answer to one line of a list, as the person saw that line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LineAnswer {
    pub need: String,
    pub rev: u64,
    /// Counts from 0.
    pub choice: u8,
    /// The person's words for this line only.
    #[serde(default)]
    pub note: String,
}

/// `factory` is the factory's [`key`](super::key).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Answers `need` as it was at `rev`; `choice` counts from 0.
    Answer { factory: String, need: String, rev: u64, choice: u8, #[serde(default)] note: String },
    /// Asks something back before answering.
    AskBack { factory: String, need: String, text: String },
    /// Takes an answer back while that is possible.
    Reopen { factory: String, need: String },
    Tell { factory: String, kind: TellKind, text: String },
    RoundStart { factory: String, #[serde(default)] title: String, #[serde(default)] build: String },
    RoundNote { factory: String, round: String, words: String, #[serde(default)] picture: String, #[serde(default)] build: String },
    RoundEnd { factory: String, round: String },
    /// Undoes something that was handled without the person.
    Undo { factory: String, handled: String },
    Loop { factory: String, id: String, act: LoopAct },
    /// "Less of this", "always show this".
    LoopFeedback { factory: String, id: String, text: String },
    Control { factory: String, act: ControlAct },
    PinTile { factory: String, tile: String, on: bool },
    /// Connects the `factory.yaml` of a group, as the person saw it.
    Connect { group: String, fingerprint: String },
    Disconnect { factory: String },
    /// Approves the changed programs, folders and controls the person saw.
    Approve { factory: String, fingerprint: String },
    ConnectTask { factory: String, task: ConnectedTask },
    /// Accepts or declines to move a kind of work one lane down.
    Offer { factory: String, kind: String, accept: bool },
    Standing { factory: String, id: String, act: StandingAct },
    Queue { factory: String, todo: String, act: QueueAct },
    /// Takes the factory over from another engine: `handover` is the content
    /// of the file that it wrote. The factory is paused after it.
    TakeOver { factory: String, handover: serde_json::Value },
    /// Copies an example factory (`works::examples`) into the folder of a group.
    Example { group: String, id: String },
    /// Answers the lines of a list that the person saw, each one checked and
    /// kept alone. `list` only says where on the page they stood.
    AnswerLines { factory: String, #[serde(default)] list: String, lines: Vec<LineAnswer> },
    /// The same for many todos ([`QUEUE_MANY`] at most), as one act. The
    /// answer names those that it is refused for, with the reason.
    QueueMany { factory: String, todos: Vec<String>, act: QueueAct },
    Feedback { factory: String, post: Box<super::feedback::Submission> },
    FeedbackAnswer { factory: String, id: String, rev: u64, acted: bool, text: String },
    FeedbackRead { factory: String, id: String, rev: u64 },
}

/// So many todos in one [`Op::QueueMany`].
pub const QUEUE_MANY: usize = 500;

impl Op {
    /// What decides for the person or lets the factory do more: only a window
    /// that the service knows may do it. To resume after a stop is one of these
    /// too, but only the engine knows of the stop.
    pub fn decides(&self) -> bool {
        match self {
            Op::Feedback { .. } | Op::Answer { .. } | Op::AnswerLines { .. } | Op::Approve { .. } | Op::Connect { .. } | Op::ConnectTask { .. } | Op::TakeOver { .. } | Op::Example { .. } => true,
            // A rule is read by each run; the rest of what the person tells is not.
            Op::Tell { kind, .. } => matches!(kind, TellKind::Rule | TellKind::Chat),
            Op::Offer { accept, .. } => *accept,
            Op::Standing { act, .. } => matches!(act, StandingAct::Grant { .. }),
            Op::Loop { act, .. } => *act == LoopAct::Up,
            Op::Control { act, .. } => *act == ControlAct::EndEmergency,
            // A hold is the safe direction; the core keeps the person's own hold.
            Op::Queue { act, .. } | Op::QueueMany { act, .. } => !matches!(act, QueueAct::Hold { .. }),
            _ => false,
        }
    }
}
