//! Loops: work that comes back (design §8).

/// Results and numbers kept for each loop (the newest).
pub const MAX_LOOP_RESULTS: usize = 60;
pub const MAX_LOOP_NUMBERS: usize = 200;

words! {
    pub enum LoopKind { Watcher, Maker, Reporter, }
    /// Whether a loop runs when it should.
    pub enum LoopState {
        New,
        OnTime,
        Late,
        Missed,
        Failed,
        Paused,
    }
    /// How one run ended.
    pub enum LoopWord { Found, Nothing, Failed, }
    /// Who runs it.
    pub enum LoopSource {
        /// The factory's file.
        Factory,
        /// A passive agent.
        Passive,
        Automation,
        /// A system task that the person connected.
        System,
    }
}

impl LoopState {
    /// Its mark: one cell, never only a colour.
    pub fn glyph(self) -> &'static str {
        match self {
            LoopState::New => "○",
            LoopState::OnTime => "✓",
            LoopState::Late => "◔",
            LoopState::Missed => "✗",
            LoopState::Failed => "!",
            LoopState::Paused => "Ⅱ",
            LoopState::Unknown => "?",
        }
    }

    /// For people.
    pub fn word(self) -> &'static str {
        match self {
            LoopState::New => "new",
            LoopState::OnTime => "on time",
            LoopState::Late => "late",
            LoopState::Missed => "missed",
            LoopState::Failed => "failed",
            LoopState::Paused => "paused",
            LoopState::Unknown => "unknown",
        }
    }
}

data! {
    pub struct LoopResult {
        pub at_ms: u64,
        pub took_ms: u64,
        pub word: LoopWord,
        pub line: String,
        pub number: Option<f64>,
    }

    /// What the service keeps about a loop.
    pub struct LoopRecord {
        /// Oldest first, at most [`MAX_LOOP_RESULTS`].
        pub results: Vec<LoopResult>,
        /// (time, number), oldest first, at most [`MAX_LOOP_NUMBERS`].
        #[serde(with = "crate::works::finite::pairs")]
        pub numbers: Vec<(u64, f64)>,
        /// The last planned time it ran for (never twice for one).
        pub last_slot: String,
        pub last_ms: Option<u64>,
        /// 1 proposes, 2 works with a checker, 3 works alone (0: not set).
        pub freedom: u8,
        pub paused: bool,
        pub nothing_in_a_row: u32,
        pub nothing_since_ms: Option<u64>,
        /// "Keep it?" was asked.
        pub keep_asked: bool,
    }

    /// A system task that the person connected as a loop.
    pub struct ConnectedTask {
        /// The task's name in the system.
        pub name: String,
        pub title: String,
        pub why: String,
        pub every_ms: Option<u64>,
        pub grace_ms: Option<u64>,
    }
}
