//! Standing approvals: an action that a person allowed until a time.

use serde::{Deserialize, Serialize};

/// What a standing approval can cover. There is no kind for money, rights or
/// rules, and a kind this version does not know is refused.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StandingAction {
    Publish { place: String },
    DeleteWithCopy { folder: String, copy_to: String },
    /// After the named check passed for the item.
    MergeAfter { target: String, check: String },
    Push { remote: String, branch: String },
    #[default]
    #[serde(other)]
    Unknown,
}

data! {
    pub struct Standing {
        pub id: String,
        /// Grows when the proposal changes: a person grants what the person saw.
        pub rev: u64,
        pub action: StandingAction,
        /// Loops or stages; empty: all.
        pub only: Vec<String>,
        pub per_day: u32,
        pub why: String,
        pub proposed_by: String,
        pub granted_by: String,
        pub granted_ms: Option<u64>,
        pub until_ms: u64,
        pub ended_ms: Option<u64>,
        /// Why it ended.
        pub ended_why: String,
        /// Oldest first, the last 50.
        pub used: Vec<Use>,
    }

    pub struct Use {
        pub at_ms: u64,
        pub item: String,
        pub run: String,
        /// `None`: the run did not end yet.
        pub outcome: Option<bool>,
    }
}
