//! What a note or report belongs to: the goal, round and loop of the work
//! it is written in.
//!
//! Each value is the first of: the option (`--goal`, `--round`, `--loop`;
//! `none`: leave it empty), the step a worker was started for
//! (`ATELIER_STEP`: its goal and its round) and its loop (`ATELIER_LOOP`),
//! the newest step the session (`ATELIER_SESSION`) claimed. Whatever cannot
//! be found stays empty: a note is never refused for it.

use std::path::Path;

use canvas_model::todos::{TodoBook, WorkRefs};
use canvas_model::works::{ENV_LOOP, ENV_ROUND, ENV_STEP, ENV_WORKS};

/// The process's environment, for [`resolve`].
pub fn env(name: &str) -> Option<String> {
    canvas_common::env::var(name).ok()
}

pub(crate) fn registration(home: &Path, key: &str) -> Option<crate::works::Registration> {
    if key.is_empty() { return None; }
    crate::works::connected(home).ok()?.into_iter().find(|r| r.key == key)
}

/// The goal, round and loop of what is written now.
pub fn resolve(home: &Path, given: WorkRefs, env: &dyn Fn(&str) -> Option<String>) -> WorkRefs {
    let env = |name: &str| env(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let mut found = WorkRefs { loop_id: env(ENV_LOOP).unwrap_or_default(), ..Default::default() };
    let (step, session) = (env(ENV_STEP), env("ATELIER_SESSION"));
    if (given.goal.is_empty() || given.round.is_empty()) && (step.is_some() || session.is_some()) {
        let canvas = match env(ENV_WORKS) {
            Some(key) => registration(home, &key).map(|r| r.canvas).unwrap_or_default(),
            None => crate::cli::routing(home).canvas,
        };
        let book = if crate::doc::valid_canvas_id(&canvas) { crate::todos_cli::load(home, &canvas) } else { TodoBook::default() };
        let id = step.or_else(|| session.and_then(|s| book.claimed_by_session(&s).map(|t| t.id.clone())));
        if let Some(id) = id {
            found.goal = book.goal_of(&id).map(|g| g.id.clone()).unwrap_or_default();
            found.round = book.chain(&id).into_iter().find_map(|t| t.round.clone()).unwrap_or_default();
        }
    }
    if found.round.is_empty() { found.round = env(ENV_ROUND).unwrap_or_default(); }
    let one = |given: String, found: String| match given.trim() {
        "" => WorkRefs::check("work", &found).unwrap_or_default(),
        none if none.eq_ignore_ascii_case("none") => String::new(),
        _ => given,
    };
    WorkRefs { goal: one(given.goal, found.goal), round: one(given.round, found.round), loop_id: one(given.loop_id, found.loop_id) }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use canvas_model::todos::{Actor, Ctx, Level, NewTodo, TodoOp};

    use super::*;

    /// A home whose routed canvas has goal BRD-001 > request BRD-002 (round
    /// "r7") > step BRD-003, claimed by s1.
    fn home_with_chain() -> PathBuf {
        let home = std::env::temp_dir().join(format!("cc-work-context-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(home.join("bus")).unwrap();
        std::fs::write(home.join("bus").join("routing.json"), serde_json::to_string(&crate::bus::Routing { canvas: "c1".into(), ..Default::default() }).unwrap()).unwrap();
        let (mut book, ctx, you) = (TodoBook::default(), Ctx::at(1_793_000_000_000), Actor::human());
        book.apply(TodoOp::AddBoard { name: "Board".into(), prefix: Some("BRD".into()), parent: None, groups: vec![], x: None, y: None }, &you, &ctx).unwrap();
        for (level, parent, round) in [(Level::Goal, None, None), (Level::Request, Some("BRD-001"), Some("r7")), (Level::Step, Some("BRD-002"), None)] {
            let new = NewTodo { board: "Board".into(), title: "T".into(), level: Some(level), parent: parent.map(str::to_owned), round: round.map(str::to_owned), ..Default::default() };
            book.apply(TodoOp::Add(Box::new(new)), &you, &ctx).unwrap();
        }
        book.apply(TodoOp::Claim { id: "BRD-003".into(), force: false, session: None }, &Actor::agent("s1", "S1"), &ctx).unwrap();
        crate::paths::write_atomic(&crate::todos_cli::book_path(&home, "c1"), serde_json::to_string(&book).unwrap().as_bytes()).unwrap();
        home
    }

    #[test]
    fn workers_resolve_their_own_canvas_even_with_another_one_in_front() {
        let home = home_with_chain();
        let reg = crate::works::Registration { key: "paint".into(), canvas: "c2".into(), group: "g2".into(), ..Default::default() };
        crate::works::set_connected(&home, &[reg]).unwrap();
        let env = |name: &str| match name {
            ENV_STEP => Some("BRD-003".into()),
            ENV_WORKS => Some("paint".into()),
            ENV_ROUND => Some("r9".into()),
            _ => None,
        };
        let refs = resolve(&home, WorkRefs::default(), &env);
        assert_eq!((refs.goal.as_str(), refs.round.as_str()), ("", "r9"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_note_gets_the_goal_of_its_step() {
        // The stored book: goal BRD-001 > request BRD-002 (round "r7") > step BRD-003, claimed by s1.
        let home = home_with_chain();
        let env = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        let refs = |goal: &str, round: &str, loop_id: &str| WorkRefs { goal: goal.into(), round: round.into(), loop_id: loop_id.into() };
        let none = WorkRefs::default;
        assert_eq!(resolve(&home, none(), &env(&[("ATELIER_STEP", "BRD-003"), ("ATELIER_LOOP", "tests")])), refs("BRD-001", "r7", "tests"));
        assert_eq!(resolve(&home, none(), &env(&[("ATELIER_SESSION", "s1")])), refs("BRD-001", "r7", ""));
        assert_eq!(resolve(&home, refs("BRD-009", "", ""), &env(&[("ATELIER_STEP", "BRD-003")])).goal, "BRD-009");
        assert_eq!(resolve(&home, refs("none", "none", ""), &env(&[("ATELIER_STEP", "BRD-003")])), none());
        assert_eq!(resolve(&home, none(), &env(&[("ATELIER_STEP", "BRD-099")])), none());
        assert_eq!(resolve(&home.join("nowhere"), none(), &env(&[("ATELIER_STEP", "BRD-003")])), none());
        let _ = std::fs::remove_dir_all(home);
    }
}
