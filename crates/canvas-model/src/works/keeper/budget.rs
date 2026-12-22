//! The budget of each agent program: modes, limits of use, sign-in.

use serde::{Deserialize, Serialize};

/// Why an agent program refused to work. Never the step's fault.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    /// Its limit of use is reached.
    Limit { resets_ms: Option<u64> },
    /// It is not signed in.
    Login,
}
