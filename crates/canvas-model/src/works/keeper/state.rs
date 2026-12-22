//! What the decision core remembers, sees and answers.

use serde::{Deserialize, Serialize};

use super::budget::Fault;
use super::talk::Report;

/// What a run is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    #[default]
    Maker,
    Checker,
    Planner,
    Loop,
    /// One small question that shows whether an agent program works again.
    Probe,
}

/// Where a run is. `Intended` is on disk before the runner starts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Intended,
    Running,
    Ended(Outcome),
}

data! {
    /// Signs of life of a run; each number only grows.
    pub struct Beat {
        /// Bytes of output.
        pub bytes: u64,
        /// Processor time of its process tree.
        pub cpu_ms: u64,
        /// Processor time of its live declared helpers.
        pub helpers: u64,
    }
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The program ended well; the report says what came of it.
    Good,
    Failed(String),
    Crashed(String),
    Fault(Fault),
    /// The computer or the runner stopped.
    Interrupted,
    /// Somebody stopped it.
    Stopped,
    NoProgress,
    OverTime,
}

/// What the run folder says about a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum RunFact {
    /// No runner has it yet.
    Unclaimed,
    /// It can never start.
    Void,
    Live(Beat),
    /// Its runner is gone and left no result.
    Dead,
    /// With the flags of the check program.
    Result(Outcome, Option<Report>, Vec<String>),
}
