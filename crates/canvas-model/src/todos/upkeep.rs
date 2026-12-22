//! What the service does to a book by itself: the archive, the migration of
//! an old book, and the pull requests it should ask about. None of it is a
//! [`TodoOp`]: nobody can ask for it.

use super::*;

/// A step nobody touched for this many days goes to the archive.
pub const ARCHIVE_DAYS: u32 = 14;
const DAY: u64 = 86_400_000;
/// How the reason starts that the service gives a step in review whose pull
/// request was closed without a merge.
pub const CLOSED_PR: &str = "its pull request was closed without a merge";

impl TodoBook {
    /// Puts quiet steps in the archive: backlog or todo, not changed for
    /// `days` (of their board; 0: never) since the later of their last
    /// change and the migration, not claimed, not blocked, no child that is
    /// still open here. They stay in the book. Answers how many.
    pub fn archive(&mut self, now: u64, days: impl Fn(&str) -> u32) -> usize {
        let since = self.migration.as_ref().map_or(0, |m| m.ms);
        let key = |id: &str| parse_id(id).map_or_else(|| id.trim().to_ascii_uppercase(), |(p, n)| format_id(&p, n));
        let parents: BTreeSet<String> = self.todos.iter().filter(|t| !t.status.closed() && t.archived_ms.is_none()).filter_map(|t| t.parent.as_deref()).map(key).collect();
        let quiet = |t: &Todo| {
            let days = u64::from(days(&t.board));
            t.level == Level::Step
                && t.archived_ms.is_none()
                && matches!(t.status, Status::Backlog | Status::Todo)
                && t.claimed_by.is_none()
                && days > 0
                && now >= t.updated_ms.max(since).saturating_add(days * DAY)
                && !parents.contains(&key(&t.id))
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

    pub fn stuck(&self) -> Vec<&Todo> {
        Vec::new()
    }

    /// The pull requests (links) that steps in review wait for, in book order.
    pub fn awaited_prs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for todo in self.todos.iter().filter(|t| t.level == Level::Step && t.status == Status::InReview) {
            let checked = |target: &str| todo.proof.iter().any(|p| p.checked() && p.kind == "pr" && ops::pr_key(&p.target) == ops::pr_key(target));
            for target in todo.prs().map(|l| &l.target).chain(todo.proof.iter().filter(|p| p.kind == "pr").map(|p| &p.target)) {
                if !checked(target) && !out.contains(target) {
                    out.push(target.clone());
                }
            }
        }
        out
    }
}
