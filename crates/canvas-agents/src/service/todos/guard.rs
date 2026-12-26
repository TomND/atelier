//! Commands that name no session, on the boards of factories. A worker can
//! delete the variable that names its session (or name an automation), and can
//! say `--as-me`. So on a board from which a factory takes its work such a
//! command is a program and never the person: it may propose and comment.
//! Other boards know no factory and stay as they are.

use std::path::Path;

use canvas_model::todos::{Actor, Facts, TodoBook, TodoOp};
use canvas_model::works::keeper::KEEPER;

/// The canvas groups that have a connected factory.
pub(in crate::service) enum Factories {
    Of(Vec<String>),
    /// Nobody can say which: each group counts as one.
    Unread,
}

impl Factories {
    /// Reads a file: never called under the book's lock.
    pub(in crate::service) fn read(home: &Path, canvas: &str) -> Factories {
        match crate::works::connected(home) {
            Ok(all) => Factories::Of(all.into_iter().filter(|one| one.canvas == canvas).map(|one| one.group).collect()),
            Err(_) => Factories::Unread,
        }
    }

    fn has(&self, group: &str) -> bool {
        match self {
            Factories::Of(groups) => groups.iter().any(|one| one == group),
            Factories::Unread => true,
        }
    }
}

struct Look<'a> {
    book: &'a TodoBook,
    facts: &'a Facts,
    factories: &'a Factories,
}

impl Look<'_> {
    /// A board (id) of a group with a factory, or a swimlane of one.
    fn works(&self, board: &str) -> bool {
        let linked = |id: &str| self.book.board(id).is_some_and(|b| b.canvas_groups.iter().any(|group| self.factories.has(group)));
        linked(board) || self.book.board(board).and_then(|b| b.parent.as_deref()).is_some_and(linked)
    }

    /// A board as a person names it, with its swimlanes.
    fn board(&self, name: &str) -> bool {
        self.book.find_board(name).is_some_and(|b| self.book.lane_ids(&b.id).iter().any(|id| self.works(id)))
    }

    /// A todo on such a board, or one above or below such a todo: what is
    /// above it says whose work it is.
    fn todo(&self, id: &str) -> bool {
        let Some(todo) = self.book.todo(id) else {
            // One that left the book (*Open again*).
            return self.facts.closed.iter().any(|t| self.works(&t.board));
        };
        self.book.chain(&todo.id).iter().any(|t| self.works(&t.board)) || self.book.todos.iter().any(|t| self.works(&t.board) && self.book.chain(&t.id).iter().any(|above| above.id == todo.id))
    }

    fn touches(&self, op: &TodoOp) -> bool {
        match op {
            TodoOp::Add(new) => self.board(&new.board) || new.parent.as_deref().is_some_and(|id| self.todo(id)),
            TodoOp::AddBoard { parent, groups, .. } => parent.as_deref().is_some_and(|b| self.board(b)) || groups.iter().any(|g| self.factories.has(g)),
            TodoOp::LinkBoard { board, group, .. } => self.board(board) || self.factories.has(group),
            TodoOp::UpdateBoard { board, .. } | TodoOp::MoveBoard { board, .. } | TodoOp::DeleteBoard { board, .. } | TodoOp::Import { board, .. } => self.board(board),
            TodoOp::DecideMany { ids, .. } => ids.iter().any(|id| self.todo(id)),
            TodoOp::GoodMany { todos } => todos.iter().any(|one| self.todo(&one.id)),
            // These change the levels of todos on all boards.
            TodoOp::KeepSteps { .. } | TodoOp::Candidates { .. } => self.book.boards.iter().any(|b| self.works(&b.id)),
            // A file with the same text as `todo list`.
            TodoOp::SetMirror { .. } => false,
            TodoOp::Update(update) => self.todo(&update.id) || update.parent.as_deref().is_some_and(|id| self.todo(id)),
            TodoOp::Move { id, board, .. } => self.todo(id) || board.as_deref().is_some_and(|b| self.board(b)),
            TodoOp::Relate { id, other, .. } | TodoOp::Unrelate { id, other, .. } | TodoOp::Merge { id, into: other } => self.todo(id) || self.todo(other),
            other => other.todo_id().is_some_and(|id| self.todo(id)),
        }
    }
}

/// A todo that a factory has to do with.
pub(super) fn of_factory(book: &TodoBook, factories: &Factories, id: &str) -> bool {
    Look { book, facts: &Facts::default(), factories }.todo(id)
}

/// A session or an automation does not bring a board to a factory: what is on
/// it was said for other work.
pub(super) fn links(factories: &Factories, op: &TodoOp) -> Result<(), String> {
    match op {
        TodoOp::LinkBoard { group, unlink: false, .. } if factories.has(group.trim()) => Err("a factory works in this group, so an agent does not link a board to it: decide this in a window of Atelier".into()),
        _ => Ok(()),
    }
}

/// Only the service can give work the Keeper's name, even before a move.
pub(super) fn command(name: &str) -> Actor {
    let name = name.trim();
    Actor::bot(if name.is_empty() || name.eq_ignore_ascii_case(KEEPER) { "a command" } else { name })
}

/// An operation of a command that names no session (`bot`: the automation that
/// it names). `None`: no factory has to do with it, so it goes on as ever.
/// `Some`: who does it, and the operation as it may be done. `Err`: only a
/// person in a window does this.
pub(super) fn unproven(book: &TodoBook, facts: &Facts, factories: &Factories, op: &TodoOp, bot: Option<&str>, as_me: bool) -> Result<Option<(Actor, TodoOp)>, String> {
    if !(Look { book, facts, factories }).touches(op) {
        return Ok(None);
    }
    let refused = |what: &str| Err(format!("{what}, and a factory works on this board: decide this in a window of Atelier"));
    if as_me {
        return refused("every program can say --as-me");
    }
    let op = match op {
        TodoOp::Note { .. } => op.clone(),
        TodoOp::Add(new) => {
            let mut new = new.clone();
            new.propose = true;
            new.why.get_or_insert_with(|| "added by a program without a session: nobody can say who it was".into());
            TodoOp::Add(new)
        }
        _ => return refused("nobody can say which program asks for this: it may only propose a todo or add a note"),
    };
    Ok(Some((command(bot.unwrap_or_default()), op)))
}
