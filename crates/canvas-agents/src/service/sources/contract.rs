//! What every outside board does for the service, and how outside text is
//! made safe to keep and show. A connection answers in tickets and
//! [`SourceError`]s; when it is asked and what follows is `mod.rs`'s.

use canvas_model::works::sources::{Ticket, TicketState};

/// Longest title (characters).
pub const MAX_TITLE: usize = 300;
/// Longest text (bytes). With its "…" it still fits a todo's body.
pub const MAX_TEXT: usize = 64 * 1024 - 3;
/// The newest comments of a ticket that are kept, and their longest text (bytes).
pub const MAX_COMMENTS: usize = 50;
pub const MAX_COMMENT: usize = 16 * 1024;
/// Labels of a ticket, and the longest names and links (characters).
pub const MAX_LABELS: usize = 50;
pub const MAX_NAME: usize = 100;

/// One page of tickets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub tickets: Vec<Ticket>,
    /// The newest change on the page, also of what is no ticket (0: none).
    pub newest_ms: u64,
    /// There may be another page.
    pub full: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SourceError {
    /// Nobody is signed in (what to do).
    SignIn(String),
    /// The account may not read, or not write, there (what the source says).
    NoAccess(String),
    /// The source answers and has no such ticket.
    Missing,
    /// The rate limit: no call before this time.
    Limited { until_ms: u64 },
    /// The place or the ticket is another one than the person chose.
    Changed(String),
    /// Anything else: tried again later.
    Failed(String),
}

/// A place that is read, for example a repository.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    /// Its lasting id: another place under the same name has another one.
    pub id: String,
    /// The target that names it now (empty: the source does not say it).
    pub target: String,
}

/// One connected board. Every text it answers went through [`clean`].
pub trait Connection: Send {
    /// The place itself, whatever name leads there.
    fn identity(&self) -> Result<Place, SourceError>;
    /// Open tickets, page by page (from 1).
    fn list(&self, page: u32) -> Result<Page, SourceError>;
    /// One ticket with its comments.
    fn get(&self, key: &str) -> Result<Ticket, SourceError>;
    /// Tickets of every state changed at `since_ms` or later, oldest change first.
    fn changes_since(&self, since_ms: u64, page: u32) -> Result<Page, SourceError>;
    /// Gives the ticket this state (having it already is no error).
    fn set_state(&self, key: &str, state: TicketState) -> Result<(), SourceError>;
    /// Adds a comment and answers its id. `mark` finds it again: a second
    /// call with the same mark adds nothing.
    fn comment(&self, key: &str, text: &str, mark: &str) -> Result<String, SourceError>;
}

/// Characters that show nothing and can hide or reorder text.
fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}'
    )
}

/// Outside text that can be kept and shown: without control characters
/// (except newline and tab) and hidden marks, at most `max` bytes and then "…".
pub fn clean(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let c = match c {
            '\r' if chars.peek() == Some(&'\n') => continue,
            '\u{2028}' | '\u{2029}' => '\n',
            c if (c.is_control() && !matches!(c, '\n' | '\t')) || hidden(c) => continue,
            c => c,
        };
        if out.len() + c.len_utf8() > max {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}

/// [`clean`] text on one line, at most `max` characters (with the "…").
pub fn clean_line(text: &str, max: usize) -> String {
    // No more is looked at than could be shown.
    let line = clean(text, max.saturating_mul(16)).split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    line.chars().take(max.saturating_sub(1)).chain(['…']).collect()
}

/// A link that a window may offer to open: `http` or `https` with a host,
/// without credentials and hidden characters. Empty: it is none.
pub fn clean_link(text: &str) -> String {
    let text = text.trim();
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or_default();
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let plain = text.len() <= 2_000 && !text.chars().any(|c| c.is_control() || c.is_whitespace() || hidden(c) || matches!(c, '<' | '>' | '"' | '\\' | '`'));
    if plain && host.starts_with(|c: char| c.is_alphanumeric() || c == '[') && !host.contains('@') { text.to_owned() } else { String::new() }
}

#[cfg(test)]
pub(super) use testing::{MemoryBoard, check_contract, ticket};

#[cfg(test)]
mod testing {
    use std::sync::{Arc, Mutex};

    use super::*;
    use canvas_model::works::sources::TicketComment;

    const PAGE: usize = 100;

    /// An open ticket that changed at `updated_ms`.
    pub fn ticket(key: &str, updated_ms: u64) -> Ticket {
        Ticket { key: key.into(), title: format!("Ticket {key}"), text: format!("Text of {key}"), author: "ana".into(), url: format!("https://example.org/{key}"), updated_ms, uid: format!("u{key}"), ..Default::default() }
    }

    type During = Box<dyn FnMut(&str) + Send>;

    #[derive(Default)]
    struct State {
        tickets: Vec<Ticket>,
        marks: Vec<(String, String)>,
        calls: Vec<String>,
        fail: Vec<(String, SourceError)>,
        during: Option<During>,
        /// Another place has the name now.
        replaced: bool,
        /// The name that the place has now, when it was renamed.
        renamed: String,
    }

    /// A board in memory. Clones are the same board.
    #[derive(Clone, Default)]
    pub struct MemoryBoard(Arc<Mutex<State>>);

    impl MemoryBoard {
        pub fn new(tickets: Vec<Ticket>) -> Self {
            let board = Self::default();
            board.state().tickets = tickets;
            board
        }

        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Every call so far (`get 7`, `list 1`, …).
        pub fn calls(&self) -> Vec<String> {
            self.state().calls.clone()
        }

        /// How many calls had this name.
        pub fn count(&self, name: &str) -> usize {
            self.state().calls.iter().filter(|c| c.split(' ').next() == Some(name)).count()
        }

        /// The next call of this name (empty: any) fails.
        pub fn fail_next(&self, name: &str, error: SourceError) {
            self.state().fail.push((name.into(), error));
        }

        /// Runs during every call, before it is answered.
        pub fn during(&self, f: impl FnMut(&str) + Send + 'static) {
            self.state().during = Some(Box::new(f));
        }

        /// Somebody outside changes a ticket.
        pub fn edit(&self, key: &str, f: impl FnOnce(&mut Ticket)) {
            f(self.state().tickets.iter_mut().find(|t| t.key == key).expect("the ticket"));
        }

        /// Another board gets the name of this one.
        pub fn replace(&self) {
            self.state().replaced = true;
        }

        /// The place itself gets another name.
        pub fn rename(&self, target: &str) {
            self.state().renamed = target.into();
        }

        pub fn add(&self, ticket: Ticket) {
            self.state().tickets.push(ticket);
        }

        pub fn delete(&self, key: &str) {
            self.state().tickets.retain(|t| t.key != key);
        }

        pub fn ticket(&self, key: &str) -> Ticket {
            self.state().tickets.iter().find(|t| t.key == key).expect("the ticket").clone()
        }

        fn call(&self, name: &str, about: &str) -> Result<(), SourceError> {
            let line = format!("{name} {about}");
            self.state().calls.push(line.clone());
            let during = self.state().during.take();
            if let Some(mut f) = during {
                f(&line);
                self.state().during.get_or_insert(f);
            }
            let mut state = self.state();
            match state.fail.iter().position(|(n, _)| n.is_empty() || n == name) {
                Some(at) => Err(state.fail.remove(at).1),
                None => Ok(()),
            }
        }

        fn page(mut found: Vec<Ticket>, page: u32) -> Page {
            found.iter_mut().for_each(|t| t.comments.clear());
            let tickets: Vec<Ticket> = found.into_iter().skip((page as usize - 1) * PAGE).take(PAGE).collect();
            Page { newest_ms: tickets.iter().map(|t| t.updated_ms).max().unwrap_or(0), full: tickets.len() == PAGE, tickets }
        }
    }

    impl Connection for MemoryBoard {
        fn identity(&self) -> Result<Place, SourceError> {
            self.call("identity", "")?;
            let state = self.state();
            Ok(Place { id: if state.replaced { "another".into() } else { format!("memory/{:p}", Arc::as_ptr(&self.0)) }, target: state.renamed.clone() })
        }

        fn list(&self, page: u32) -> Result<Page, SourceError> {
            self.call("list", &page.to_string())?;
            Ok(Self::page(self.state().tickets.iter().filter(|t| t.state == TicketState::Open).cloned().collect(), page))
        }

        fn get(&self, key: &str) -> Result<Ticket, SourceError> {
            self.call("get", key)?;
            self.state().tickets.iter().find(|t| t.key == key).cloned().ok_or(SourceError::Missing)
        }

        fn changes_since(&self, since_ms: u64, page: u32) -> Result<Page, SourceError> {
            self.call("changes_since", &format!("{since_ms} {page}"))?;
            let mut found: Vec<Ticket> = self.state().tickets.iter().filter(|t| t.updated_ms >= since_ms).cloned().collect();
            found.sort_by_key(|t| t.updated_ms);
            Ok(Self::page(found, page))
        }

        fn set_state(&self, key: &str, state: TicketState) -> Result<(), SourceError> {
            self.call("set_state", &format!("{key} {state:?}"))?;
            let mut held = self.state();
            let ticket = held.tickets.iter_mut().find(|t| t.key == key).ok_or(SourceError::Missing)?;
            if ticket.state != state {
                ticket.state = state;
                ticket.updated_ms += 1;
            }
            Ok(())
        }

        fn comment(&self, key: &str, text: &str, mark: &str) -> Result<String, SourceError> {
            self.call("comment", key)?;
            let mut held = self.state();
            if let Some((_, id)) = held.marks.iter().find(|(m, _)| m == mark) {
                return Ok(id.clone());
            }
            let ticket = held.tickets.iter_mut().find(|t| t.key == key).ok_or(SourceError::Missing)?;
            let id = format!("c{}", ticket.comments.len() + 1);
            ticket.updated_ms += 1;
            let ms = ticket.updated_ms;
            ticket.comments.push(TicketComment { id: id.clone(), author: "me".into(), text: text.into(), ms });
            held.marks.push((mark.into(), id.clone()));
            Ok(id)
        }
    }

    /// What must hold for any connection. `make` gives it a board with these
    /// tickets (keys are numbers).
    pub fn check_contract(make: &dyn Fn(Vec<Ticket>) -> Box<dyn Connection>) {
        let with = |key: &str, ms: u64, state| Ticket { state, ..ticket(key, ms) };
        // Times are whole seconds: some boards know no others.
        let board = make(vec![with("1", 3_000, TicketState::Open), with("2", 1_000, TicketState::Done), with("3", 2_000, TicketState::Declined), with("4", 4_000, TicketState::Open)]);
        let keys = |page: &Page| page.tickets.iter().map(|t| t.key.clone()).collect::<Vec<_>>();

        assert!(!board.identity().unwrap().id.is_empty() && board.identity() == board.identity());
        let open = board.list(1).unwrap();
        assert!(open.tickets.iter().all(|t| !t.uid.is_empty() && board.get(&t.key).unwrap().uid == t.uid) && open.tickets[0].uid != open.tickets[1].uid, "a lasting id, everywhere the same");
        let mut listed = keys(&open);
        listed.sort();
        assert_eq!((listed, open.full), (vec!["1".to_owned(), "4".to_owned()], false), "open tickets only");
        assert!(board.list(2).unwrap().tickets.is_empty());

        let changed = board.changes_since(2_000, 1).unwrap();
        assert_eq!((keys(&changed), changed.newest_ms), (vec!["3".to_owned(), "1".to_owned(), "4".to_owned()], 4_000), "the time itself, every state, oldest first");
        let all = board.changes_since(0, 1).unwrap();
        assert_eq!(all.tickets.iter().map(|t| t.state).collect::<Vec<_>>(), [TicketState::Done, TicketState::Declined, TicketState::Open, TicketState::Open]);

        let one = board.get("1").unwrap();
        assert_eq!((one.key.as_str(), one.title.as_str(), one.text.as_str(), one.author.as_str(), one.state, one.updated_ms), ("1", "Ticket 1", "Text of 1", "ana", TicketState::Open, 3_000));
        assert_eq!(one.moved_to, None);
        assert_eq!(board.get("99").unwrap_err(), SourceError::Missing);

        for state in [TicketState::Done, TicketState::Done, TicketState::Declined, TicketState::Open, TicketState::Open] {
            board.set_state("1", state).unwrap();
            assert_eq!(board.get("1").unwrap().state, state);
        }

        let first = board.comment("1", "Done.", "m-1").unwrap();
        assert_eq!(board.comment("1", "Done.", "m-1").unwrap(), first, "one mark, one comment");
        assert_eq!(board.get("1").unwrap().comments.len(), 1);
        assert_ne!(board.comment("1", "Done again.", "m-2").unwrap(), first);
        let comments = board.get("1").unwrap().comments;
        assert_eq!((comments.len(), comments[0].id.as_str()), (2, first.as_str()));
        assert!(comments[0].text.starts_with("Done."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_board_keeps_the_contract() {
        check_contract(&|t| Box::new(MemoryBoard::new(t)));
    }

    #[test]
    fn outside_text_is_clean_and_cut() {
        assert_eq!(clean("a\u{202e}b\u{1b}[31mc\r\nd\te\0", 100), "ab[31mc\nd\te");
        assert_eq!(clean(&"é".repeat(10), 5), "éé…");
        assert_eq!(clean("é", 2), "é", "what fits is not cut");
        assert_eq!(clean("a\u{200b}\u{feff}\u{e0041}\u{2066}b\u{2028}c\rd", 100), "ab\ncd");
        assert!(clean(&"x".repeat(1 << 20), MAX_TEXT).len() <= canvas_model::todos::MAX_BODY, "it fits a todo");
    }

    #[test]
    fn a_line_is_one_line() {
        assert_eq!(clean_line("  Fix\r\n the\tpaint \u{202e}", 100), "Fix the paint");
        assert_eq!(clean_line(&"é".repeat(400), MAX_TITLE).chars().count(), MAX_TITLE);
        assert_eq!(clean_line("\u{200b}\n", 10), "");
    }

    #[test]
    fn a_link_opens_a_web_page_and_nothing_else() {
        for good in ["https://example.org/pr/4", "http://example.org", "https://git.example.org:8443/a?b=c#d"] {
            assert_eq!(clean_link(good), good);
        }
        for bad in ["", "javascript:x", "file:///x", "C:\\x", "https://", "https:///x", "https://a b", "https://me:pw@example.org", "https://example.org/\u{202e}x", "https://example.org\n", "--flag", "HTTPS"] {
            assert!(clean_link(bad).is_empty() || bad.ends_with('\n'), "{bad:?}");
        }
    }
}
