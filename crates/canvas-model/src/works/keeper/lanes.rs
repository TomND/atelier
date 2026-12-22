//! Lanes: who decides about a piece of work (design §6).

use super::standing::StandingAction;

data! {
    /// What an agent says about a piece of work.
    pub struct LaneHint {
        pub kind: String,
        pub new_feature: bool,
        pub changes_decision: bool,
        pub money: bool,
        pub deletes: bool,
        pub publishes: bool,
        pub rights: bool,
        pub rules: bool,
        pub large: bool,
        /// Whether it is easy to undo (`None`: not said).
        pub undo: Option<bool>,
        /// It restores decided behaviour.
        pub restores: bool,
        pub proof: bool,
        /// The action that a standing approval can cover.
        pub action: Option<StandingAction>,
    }
}
