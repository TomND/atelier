//! The queue: the order of work, and why a piece of work waits.

use serde::{Deserialize, Serialize};

use crate::todos::Level;
use crate::works::Lane;

/// The order of work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemClass {
    /// A person waits for it.
    Live,
    /// Repair of the factory itself.
    Care,
    RoundNote,
    Request,
    Goal,
    #[default]
    Finding,
}

/// How far the thing is that a step waits for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedState {
    Open,
    Done,
    Failed,
    Cancelled,
    #[default]
    Missing,
}

data! {
    /// An open todo, as the Keeper sees it.
    pub struct WorkItem {
        pub id: String,
        pub title: String,
        pub text: String,
        /// Kind of action or of work (`merge`, `spacing`, …).
        pub kind: String,
        /// Workers do steps; goals and requests go to the Planner.
        pub level: Level,
        pub class: ItemClass,
        pub goal: Option<String>,
        /// The owner's order of goals.
        pub goal_rank: u32,
        pub rank: f64,
        pub parent: Option<String>,
        pub done_when: Vec<String>,
        pub lane: Option<Lane>,
        /// From the todo relation "blocked by".
        pub needs: Vec<(String, NeedState)>,
        /// It is a person's own, or a step of a person's request.
        pub owner: bool,
        /// Its words come from outside.
        pub outside: bool,
        /// Its steps that are not closed.
        pub open_steps: u32,
        /// It is finished and waits for a person's judgement.
        pub in_review: bool,
        /// A person's last verdict was "not right", and nothing came after it.
        pub not_right: bool,
        pub text_hash: String,
        pub created_ms: u64,
        /// The step of a plan that made it: `<effect key>#<n>`, n from 1.
        pub made_by: String,
    }

    /// A step does not start until then.
    pub struct Hold {
        pub why: String,
        /// Empty: a person.
        pub by: String,
        pub until: Until,
    }
}

/// What ends a hold.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Until {
    #[default]
    Person,
    Time(u64),
    Step(String),
    Resource(String),
    /// An agent program can work again.
    Budget(String),
}
