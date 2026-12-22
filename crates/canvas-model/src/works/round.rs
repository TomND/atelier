//! Rounds: a person tries the work and notes what is not right (design §9).
//! What the service stores for one is the Keeper's own.

data! {
    /// A round in the Tasks screen (`bus::Snapshot::rounds`).
    pub struct RoundSummary {
        pub id: String,
        /// The factory's key.
        pub factory: String,
        pub label: String,
        pub started_ms: u64,
        pub ended_ms: Option<u64>,
        /// Notes without a verdict.
        pub open: usize,
    }
}

words! {
    /// Where a note or request is, in a person's words.
    pub enum NoteState {
        Received,
        /// The person was asked something about it.
        Question,
        InWork,
        Ready,
        Accepted,
        NotRight,
    }
}
