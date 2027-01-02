//! Item references are scoped to one factory. A report id names one edition.

words! {
    pub enum Kind { Report, Brief, Need, Step, Run, Transcript, Loop, Round, Request, Goal, }
    pub enum Reaction { Useful, NotUseful, Comment, }
    pub enum State { New, Seen, Acted, }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Submission {
    Start { item: Item, passage: Option<Passage>, note: Note },
    Reply { id: String, note: Note },
}

data! {
    pub struct Item {
        pub kind: Kind,
        pub id: String,
        pub title: String,
        pub context: String,
        pub loop_id: String,
        /// Width of the formatted edition when the reader captured a passage.
        pub report_width: u16,
    }
    pub struct Passage {
        /// Zero-based Unicode scalar offset in the edition's displayed text.
        pub start: usize,
        pub quote: String,
    }
    pub struct Note {
        pub reaction: Reaction,
        pub text: String,
        /// A service-side file reference, never a command.
        pub attachment: String,
    }
    pub struct Entry {
        /// Session that recorded the owner's words or wrote the reply.
        pub session: String,
        pub lead: bool,
        pub at_ms: u64,
        pub note: Note,
    }
    pub struct Thread {
        pub id: String,
        pub rev: u64,
        pub item: Item,
        pub passage: Option<Passage>,
        pub state: State,
        pub notes: Vec<Entry>,
        pub closed: bool,
        pub changed_ms: u64,
        pub proof: String,
        /// Only set on a compact page. The service store always has the full thread.
        pub abridged: bool,
    }
}

impl Passage {
    pub fn select(text: &str, range: std::ops::Range<usize>) -> Result<Self, String> {
        if range.is_empty() || range.len() > 2000 { return Err("Select between 1 and 2000 characters.".into()); }
        let quote: String = text.chars().skip(range.start).take(range.len()).collect();
        if quote.chars().count() != range.len() || quote.trim().is_empty() { return Err("Select a passage in the report.".into()); }
        Ok(Self { start: range.start, quote })
    }
}

impl Reaction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Useful => "Useful",
            Self::NotUseful => "Not useful",
            Self::Comment => "Comment",
            Self::Unknown => "Feedback",
        }
    }
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::New => "● New",
            Self::Seen => "◉ Seen by the lead",
            Self::Acted => "✓ Acted on",
            Self::Unknown => "? Unknown",
        }
    }
}
