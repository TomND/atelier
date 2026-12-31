//! Goals, requests and steps: the level a new todo gets, which parent each
//! level may have, and the chain from a step up to its goal.

use super::*;

/// Where an operation comes from (the service knows; a window applies its
/// own ones as [`Via::Window`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Via {
    /// A window or the phone: a person looks at it.
    #[default]
    Window,
    /// `atelier todo …`; `as_me`: the caller says that it is the person
    /// (a declaration in the log, not a lock).
    Command { as_me: bool },
    /// The service itself (a merged pull request, a connected source).
    Service,
}

/// The level of a new todo that names none: a person's window asks for
/// something (a request), or adds a part to a request (a step); everything
/// else adds steps.
pub fn default_level(actor: &Actor, via: Via, parent: Option<Level>) -> Level {
    match parent {
        None | Some(Level::Goal) if actor.is_person() && via == Via::Window => Level::Request,
        _ => Level::Step,
    }
}

/// A goal has no parent, a request may have a goal, a step a goal, a
/// request or another step.
pub fn parent_allowed(child: Level, parent: Level) -> bool {
    match child {
        Level::Request => parent == Level::Goal,
        Level::Step => matches!(parent, Level::Goal | Level::Request | Level::Step),
        Level::Goal | Level::Unknown => false,
    }
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Goal, Level::Request, Level::Step];

    pub fn word(self) -> &'static str {
        match self {
            Level::Goal => "goal",
            Level::Request => "request",
            Level::Step => "step",
            Level::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Level> {
        Level::ALL.into_iter().find(|l| l.word().eq_ignore_ascii_case(text.trim()))
    }

    /// On the people's list: only a person adds, closes, judges or rewords
    /// it. A level this version does not know is treated as one.
    pub fn peoples(self) -> bool {
        self != Level::Step
    }

    /// Which parents it may have, for people.
    fn parents(self) -> &'static str {
        match self {
            Level::Goal => "a goal has no parent",
            Level::Request => "a request's parent is a goal",
            Level::Step => "a step's parent is a goal, a request or a step",
            Level::Unknown => "a newer Atelier knows its parent",
        }
    }
}

impl TodoBook {
    /// Refuses a parent that a todo of `level` cannot have (`id`: the todo,
    /// empty for a new one).
    pub(super) fn check_parent(&self, id: &str, level: Level, parent: &str) -> Result<(), String> {
        let found = self.todo(parent).ok_or_else(|| format!("no todo {} on this canvas (the parent)", parent.trim()))?;
        if parent_allowed(level, found.level) {
            return Ok(());
        }
        let child = if id.is_empty() { format!("the new {}", level.word()) } else { format!("{id} (a {})", level.word()) };
        Err(format!("{} is a {} and cannot be the parent of {child}: {}", found.id, found.level.word(), level.parents()))
    }

    /// The goal at the top of a todo's chain (a goal: itself). A chain that
    /// loops or ends early has none.
    pub fn goal_of(&self, id: &str) -> Option<&Todo> {
        self.chain(id).into_iter().find(|t| t.level == Level::Goal)
    }

    /// A todo, its parent, and so on up (each at most once).
    pub fn chain(&self, id: &str) -> Vec<&Todo> {
        let mut out: Vec<&Todo> = Vec::new();
        let mut next = self.todo(id);
        while let Some(todo) = next {
            if out.iter().any(|t| t.id == todo.id) {
                break;
            }
            out.push(todo);
            next = todo.parent.as_deref().and_then(|p| self.todo(p));
        }
        out
    }

    /// The todos directly under one, in book order.
    pub fn children(&self, id: &str) -> Vec<&Todo> {
        self.todos.iter().filter(|t| t.parent.as_deref().is_some_and(|p| same_id(p, id))).collect()
    }
}
