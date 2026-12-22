//! What the service does to a book by itself: the archive, the migration of
//! an old book, and the pull requests it should ask about. None of it is a
//! [`TodoOp`]: nobody can ask for it.

use super::*;

/// A step nobody touched for this many days goes to the archive.
pub const ARCHIVE_DAYS: u32 = 14;
/// A closed step of a factory leaves the book after this many days.
pub const LEAVE_DAYS: u64 = 7;
/// Another closed todo on the board of a factory does after this many.
pub const LEAVE_OLD_DAYS: u64 = 30;
const DAY: u64 = 86_400_000;
/// How the reason starts that the service gives a step in review whose pull
/// request was closed without a merge.
pub const CLOSED_PR: &str = "its pull request was closed without a merge";

impl TodoBook {
    /// Puts quiet steps in the archive: backlog or todo, not changed for
    /// `days` (of their board; 0: never) since the later of their last
    /// change and the migration, not claimed, not blocked, nothing open
    /// waits for them, no child that is still open here. They stay in the book. Answers how many.
    pub fn archive(&mut self, now: u64, days: impl Fn(&str) -> u32) -> usize {
        let since = self.migration.as_ref().map_or(0, |m| m.ms);
        let key = |id: &str| parse_id(id).map_or_else(|| id.trim().to_ascii_uppercase(), |(p, n)| format_id(&p, n));
        let parents: BTreeSet<String> = self.todos.iter().filter(|t| !t.status.closed() && t.archived_ms.is_none()).filter_map(|t| t.parent.as_deref()).map(key).collect();
        let waited: BTreeSet<String> = self.todos.iter().filter(|t| !t.status.closed()).flat_map(Todo::blocked_by).map(key).collect();
        let quiet = |t: &Todo| {
            let days = u64::from(days(&t.board));
            t.level == Level::Step
                && t.archived_ms.is_none()
                && matches!(t.status, Status::Backlog | Status::Todo)
                && t.claimed_by.is_none()
                && days > 0
                && now >= t.updated_ms.max(since).saturating_add(days * DAY)
                && !parents.contains(&key(&t.id))
                && !waited.contains(&key(&t.id))
                && !self.is_blocked(t)
        };
        let ids: BTreeSet<String> = self.todos.iter().filter(|t| quiet(t)).map(|t| t.id.clone()).collect();
        if ids.is_empty() {
            return 0;
        }
        self.rev += 1;
        for todo in self.todos.iter_mut().filter(|t| ids.contains(&t.id)) {
            (todo.archived_ms, todo.rev) = (Some(now), self.rev);
        }
        ids.len()
    }

    /// Takes what is closed for a long time on `boards` out of the book: a
    /// factory closes hundreds of steps, and every window gets the whole book.
    /// A step that a factory made goes after [`LEAVE_DAYS`], anything else
    /// but a goal after [`LEAVE_OLD_DAYS`]; never while its parent or a child
    /// is in the book and open, or something open waits for it. Answers them
    /// as they were: the caller keeps them in a file. Their ids stay used.
    pub fn leave(&mut self, now: u64, boards: &BTreeSet<String>) -> Vec<Todo> {
        let key = |id: &str| parse_id(id).map_or_else(|| id.trim().to_ascii_uppercase(), |(p, n)| format_id(&p, n));
        let open: BTreeSet<String> = self.todos.iter().filter(|t| !t.status.closed()).map(|t| key(&t.id)).collect();
        let held: BTreeSet<String> = self.todos.iter().filter(|t| !t.status.closed()).flat_map(|t| t.blocked_by().chain(t.parent.as_deref())).map(key).collect();
        let goes = |t: &Todo| {
            let days = if t.level == Level::Step && t.made.is_some() { LEAVE_DAYS } else { LEAVE_OLD_DAYS };
            t.level != Level::Goal
                && t.status.closed()
                && boards.contains(&t.board)
                && now >= t.updated_ms.saturating_add(days * DAY)
                && !held.contains(&key(&t.id))
                && !t.parent.as_deref().is_some_and(|parent| open.contains(&key(parent)))
        };
        let gone: BTreeSet<String> = self.todos.iter().filter(|t| goes(t)).map(|t| key(&t.id)).collect();
        if gone.is_empty() {
            return Vec::new();
        }
        let (left, stay): (Vec<Todo>, Vec<Todo>) = std::mem::take(&mut self.todos).into_iter().partition(|t| gone.contains(&key(&t.id)));
        self.todos = stay;
        self.rev += 1;
        for todo in &mut self.todos {
            todo.relations.retain(|r| !gone.contains(&key(&r.id)));
            todo.parent = todo.parent.take().filter(|parent| !gone.contains(&key(parent)));
        }
        left
    }

    /// Makes a book of an earlier version one of this version. Every todo is
    /// a step (as it reads without a level) and keeps everything it has; the
    /// archive's clock starts now. The caller has a copy of the old book.
    pub fn migrate(&mut self, now: u64) {
        if self.version >= VERSION {
            return;
        }
        self.version = VERSION;
        self.migration = Some(Migration { ms: now, ..Default::default() });
    }

    /// The pull requests (links) that steps in review wait for, in book order.
    pub fn awaited_prs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for pr in self.todos.iter().filter(|t| t.level == Level::Step && t.status == Status::InReview).flat_map(Todo::pending_prs) {
            let url = pr.url();
            if !out.contains(&url) {
                out.push(url);
            }
        }
        out
    }
}
