//! What the Keeper says to a worker (the prompt) and what a worker says back
//! (the result contract).

use serde::{Deserialize, Serialize};

use crate::works::{Lane, Proof};

use super::lanes::LaneHint;
use super::standing::StandingAction;

words! {
    /// The word of a report. A word that this version does not know is a failure.
    pub enum Word {
        Done,
        /// More of the same is left.
        Partial,
        /// Something else must happen first.
        Blocked,
        Failed,
        /// Later.
        Deferred,
        /// Loops: there is something, or there is nothing.
        Found,
        Nothing,
    }
}

data! {
    /// `report.json`, written by a worker.
    pub struct Report {
        pub result: Word,
        /// One line for people.
        pub line: String,
        pub number: Option<f64>,
        pub proof: Vec<Proof>,
        /// (name, address).
        pub links: Vec<(String, String)>,
        /// The lane that the worker suggests.
        pub lane: Option<Lane>,
        pub hint: LaneHint,
        /// Checkers: whether the work is right.
        pub verdict: Option<bool>,
        /// Steps of the Planner, or what a loop found.
        pub steps: Vec<PlannedStep>,
        pub until_ms: Option<u64>,
        /// A standing approval that it proposes.
        pub propose: Option<StandingAction>,
        /// Other fields: kept, not understood.
        pub free: serde_json::Map<String, serde_json::Value>,
    }

    pub struct PlannedStep {
        pub title: String,
        pub text: String,
        pub kind: String,
        /// The goal, request or step that it belongs to.
        pub parent: String,
        pub done_when: Vec<String>,
        /// Todo ids, or `#2`: the second step of the same plan.
        pub needs: Vec<String>,
        pub not_before_ms: Option<u64>,
        pub settings: StepSettings,
        pub lane: Option<Lane>,
        pub hint: LaneHint,
    }

    /// Settings of one step, over those of its stage.
    pub struct StepSettings {
        pub agent: Option<String>,
        pub model: Option<String>,
        pub effort: Option<String>,
        pub limit_ms: Option<u64>,
        pub folder: Option<String>,
        /// Higher goes first.
        pub priority: i8,
        /// The slow mode does not count for it (only a person sets it).
        pub exempt: bool,
    }
}

/// Why a worker gets the same step once more.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Again {
    Failed(String),
    Interrupted(String),
    Partial(String),
    CheckFailed(String),
    /// What the check program said.
    Flagged(Vec<String>),
}
