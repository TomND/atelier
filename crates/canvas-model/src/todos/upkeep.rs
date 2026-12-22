//! What the service does to a book by itself: the archive, the migration of
//! an old book, and the pull requests it should ask about. None of it is a
//! [`TodoOp`]: nobody can ask for it.

use super::*;

/// A step nobody touched for this many days goes to the archive.
pub const ARCHIVE_DAYS: u32 = 14;
/// What is closed on the board of a factory leaves the book after this many
/// days without a change.
pub const LEAVE_DAYS: u64 = 14;
const DAY: u64 = 86_400_000;
/// How the reason starts that the service gives a step in review whose pull
/// request was closed without a merge.
pub const CLOSED_PR: &str = "its pull request was closed without a merge";
/// Why a todo waits that came back from the file of what left the book: a
/// factory works on what is open, and opening again starts no work.
pub const OPENED_AGAIN: &str = "opened again from the archive: no work starts until you say so";

/// How many closed todos left the book: counts stay right with it. `asked`
/// are requests, which the board of the agents does not show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Left {
    pub steps: u32,
    pub asked: u32,
    pub canceled_steps: u32,
    pub canceled_asked: u32,
}

/// Some of what left the book, in short ([`Todo::brief`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClosedPage {
    pub todos: Vec<Todo>,
    /// Where the next page starts (`None`: that was all).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<u64>,
}

/// A todo that left the book, whole.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClosedTodo {
    pub todo: Todo,
    /// Those that left with it (what is over and under it), in short.
    pub family: Vec<Todo>,
}

impl Todo {
    /// What a row of a list shows of it.
    pub fn brief(&self) -> Todo {
        Todo { id: self.id.clone(), title: self.title.clone(), kind: self.kind, status: self.status, resolution: self.resolution, priority: self.priority, board: self.board.clone(), parent: self.parent.clone(), level: self.level, created_by: self.created_by.clone(), created_ms: self.created_ms, updated_ms: self.updated_ms, done_ms: self.done_ms, rev: self.rev, origin: self.origin.clone(), ..Todo::default() }
    }
}

impl Left {
    fn of(&mut self, todo: &Todo) -> &mut u32 {
        match (todo.status == Status::Canceled, todo.level == Level::Step) {
            (false, true) => &mut self.steps,
            (false, false) => &mut self.asked,
            (true, true) => &mut self.canceled_steps,
            (true, false) => &mut self.canceled_asked,
        }
    }

    fn add(&mut self, todo: &Todo) {
        *self.of(todo) += 1;
    }

    /// It came back.
    fn remove(&mut self, todo: &Todo) {
        let count = self.of(todo);
        *count = count.saturating_sub(1);
    }

    /// (done, canceled) of the steps, or of all.
    pub fn counts(self, all: bool) -> (usize, usize) {
        let asked = if all { (self.asked, self.canceled_asked) } else { (0, 0) };
        ((self.steps + asked.0) as usize, (self.canceled_steps + asked.1) as usize)
    }
}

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
    /// A todo goes [`LEAVE_DAYS`] after its last change, together with
    /// everything under it. It stays while something under it stays, while its
    /// parent stays (but for a goal, which keeps the count), and while
    /// something open waits for it. A goal always stays, and so does what is
    /// linked to a ticket of a source: the ticket would come in again.
    /// Answers them as they were: the caller keeps them in a file. Their ids
    /// stay used, and what stays keeps its relations to them.
    pub fn leave(&mut self, now: u64, boards: &BTreeSet<String>) -> Vec<Todo> {
        let key = |id: &str| parse_id(id).map_or_else(|| id.trim().to_ascii_uppercase(), |(p, n)| format_id(&p, n));
        let held: BTreeSet<String> = self.todos.iter().filter(|t| !t.status.closed()).flat_map(Todo::blocked_by).chain(self.todos.iter().filter(|t| t.origin.is_some()).flat_map(|t| t.relations.iter().map(|r| r.id.as_str()))).map(key).collect();
        let old = |t: &Todo| t.level != Level::Goal && t.status.closed() && t.origin.is_none() && boards.contains(&t.board) && now >= t.updated_ms.saturating_add(LEAVE_DAYS * DAY);
        let mut gone: BTreeSet<String> = self.todos.iter().filter(|t| old(t)).map(|t| key(&t.id)).filter(|id| !held.contains(id)).collect();
        let goals: BTreeSet<String> = self.todos.iter().filter(|t| t.level == Level::Goal).map(|t| key(&t.id)).collect();
        let here: BTreeSet<String> = self.todos.iter().map(|t| key(&t.id)).collect();
        // Whole families only: one that stays keeps its parent and its children.
        loop {
            let mut stay = BTreeSet::new();
            for todo in &self.todos {
                let Some(parent) = todo.parent.as_deref().map(key).filter(|p| here.contains(p) && !goals.contains(p)) else { continue };
                let id = key(&todo.id);
                match (gone.contains(&id), gone.contains(&parent)) {
                    (true, false) => _ = stay.insert(id),
                    (false, true) => _ = stay.insert(parent),
                    _ => {}
                }
            }
            if stay.is_empty() {
                break;
            }
            gone.retain(|id| !stay.contains(id));
        }
        if gone.is_empty() {
            return Vec::new();
        }
        let (left, stay): (Vec<Todo>, Vec<Todo>) = std::mem::take(&mut self.todos).into_iter().partition(|t| gone.contains(&key(&t.id)));
        self.todos = stay;
        self.rev += 1;
        for todo in &left {
            self.left.entry(todo.board.clone()).or_default().add(todo);
            if let Some(goal) = todo.parent.as_deref().map(key).filter(|p| goals.contains(p)).and_then(|p| self.todos.iter_mut().find(|t| key(&t.id) == p)) {
                goal.left.get_or_insert_default().add(todo);
                goal.rev = self.rev;
            }
        }
        left
    }

    /// What left the book from a board and its sub-boards.
    pub fn left_from(&self, board: &str) -> Left {
        self.lane_ids(board).iter().filter_map(|id| self.left.get(id)).fold(Left::default(), |sum, one| Left { steps: sum.steps + one.steps, asked: sum.asked + one.asked, canceled_steps: sum.canceled_steps + one.canceled_steps, canceled_asked: sum.canceled_asked + one.canceled_asked })
    }

    /// Whether `id` was given out and is not here: it left the book, or
    /// somebody deleted it.
    pub fn may_have_left(&self, id: &str) -> bool {
        !self.left.is_empty() && self.todo(id).is_none() && parse_id(id).is_some_and(|(prefix, n)| self.seq.get(&prefix).is_some_and(|last| n <= *last))
    }

    /// Puts what left the book in again, only to read: what is here stays as
    /// it is. Answers the ids of what came in.
    pub fn with_left(&mut self, left: Vec<Todo>) -> BTreeSet<String> {
        let here: BTreeSet<String> = self.todos.iter().map(|t| t.id.clone()).collect();
        // The newest line of each: a crash can write one twice.
        let newest: BTreeMap<String, Todo> = left.into_iter().filter(|t| !here.contains(&t.id)).map(|t| (t.id.clone(), t)).collect();
        let ids = newest.keys().cloned().collect();
        self.todos.extend(newest.into_values());
        self.left.clear();
        self.todos.iter_mut().for_each(|t| t.left = None);
        ids
    }

    /// Puts `closed` in the book again, to stay: a family that left it
    /// ([`TodoBook::leave`]), as its lines in the file say. What is in the
    /// book already stays as it is, and the counts go down by what comes in.
    /// Each keeps its id, its state and its relations. One whose board was
    /// deleted goes to the board with the letters of its id, else to that of
    /// its goal. Answers the ids that came in, in the order of the file.
    pub(super) fn bring_back(&mut self, closed: &[Todo]) -> Result<Vec<String>, String> {
        // The newest line of each, at the place of its first.
        let mut family: Vec<Todo> = Vec::new();
        for todo in closed.iter().filter(|t| self.todo(&t.id).is_none()) {
            match family.iter_mut().find(|t| t.id == todo.id) {
                Some(older) => *older = todo.clone(),
                None => family.push(todo.clone()),
            }
        }
        if self.todos.len() + family.len() > MAX_TODOS {
            return Err(format!("a canvas has at most {MAX_TODOS} todos, and {} would come back", family.len()));
        }
        let ids: Vec<String> = family.iter().map(|t| t.id.clone()).collect();
        for todo in &mut family {
            if let Some(left) = self.left.get_mut(&todo.board) {
                left.remove(todo);
            }
            let parent = todo.parent.as_deref().and_then(|p| self.todos.iter().position(|t| same_id(&t.id, p)));
            if let Some(goal) = parent.map(|i| &mut self.todos[i]).filter(|t| t.level == Level::Goal)
                && let Some(left) = &mut goal.left
            {
                left.remove(todo);
                goal.left.take_if(|left| *left == Left::default());
                goal.rev = self.rev + 1;
            }
            if parent.is_none() && todo.parent.as_deref().is_some_and(|p| !ids.iter().any(|id| same_id(id, p))) {
                // Its goal was deleted meanwhile: as for every todo under a deleted one.
                todo.parent = None;
            }
            if self.board(&todo.board).is_none() {
                let prefix = parse_id(&todo.id).map(|(prefix, _)| prefix);
                let own = self.boards.iter().find(|b| b.parent.is_none() && Some(&b.prefix) == prefix.as_ref()).map(|b| b.id.clone());
                todo.board = own.or_else(|| parent.map(|i| self.todos[i].board.clone())).ok_or_else(|| format!("the board of {} was deleted: make a board with the letters {} first", todo.id, prefix.unwrap_or_default()))?;
            }
        }
        self.left.retain(|_, left| *left != Left::default());
        self.todos.extend(family);
        Ok(ids)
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
