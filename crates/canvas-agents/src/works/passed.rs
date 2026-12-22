//! Which checks of a pull request passed, for a standing approval "merge when
//! the checks pass" (`Facts::passed`). The program of the forge says it, never
//! a worker. What is not known did not pass.
//!
//! It counts only when each pull request of the step is open, belongs to the
//! repository of the group's folder, goes to the approved branch, and has the
//! named check with a good end. A check that was left out did not pass.

use std::collections::BTreeSet;
use std::path::Path;

use canvas_model::prs::{Host, PrRef};
use canvas_model::todos::TodoBook;
use canvas_model::works::keeper::standing::StandingAction;
use canvas_model::works::keeper::state::KeeperState;
use serde_json::Value;

use super::changes;

/// The fields that [`good`] reads (`gh pr view --json`).
pub const FIELDS: &str = "state,baseRefName,statusCheckRollup";

/// A step that waits for a check.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub item: String,
    pub check: String,
    /// The branch.
    pub target: String,
    /// The step's own, or, when it has none, those of the steps before it.
    pub prs: Vec<PrRef>,
}

/// The open steps whose action needs a check.
pub fn wanted(state: &KeeperState, book: &TodoBook) -> Vec<Wanted> {
    let todo = |id: &str| book.todos.iter().find(|todo| todo.id == id);
    let of = |(id, rec): (&String, &canvas_model::works::keeper::queue::ItemRec)| {
        let Some(StandingAction::MergeAfter { target, check }) = &rec.hint.action else { return None };
        let step = todo(id).filter(|todo| todo.status.open())?;
        let prs = |todo: &canvas_model::todos::Todo| todo.pull_requests().into_iter().map(|(pr, _)| pr).collect::<Vec<_>>();
        let own = prs(step);
        let prs = if own.is_empty() { step.blocked_by().filter_map(todo).flat_map(prs).collect() } else { own };
        Some(Wanted { item: id.clone(), check: check.clone(), target: target.clone(), prs })
    };
    state.items.iter().filter_map(of).collect()
}

/// Asks for each; gives what passed, and why something is not known.
pub fn look(folder: &Path, wanted: &[Wanted], ask: impl Fn(&PrRef) -> Result<String, String>) -> (Vec<(String, String)>, Vec<String>) {
    let (mut passed, mut unknown) = (Vec::new(), Vec::new());
    let remotes = changes::git(folder, &["remote", "-v"]).unwrap_or_default();
    for one in wanted {
        let all = one.prs.iter().map(|pr| {
            if pr.host != Host::GitHub {
                return Err(format!("the checks of {} cannot be read: only GitHub is known", pr.short()));
            }
            if !remotes.lines().filter_map(|line| line.split_whitespace().nth(1)).any(|url| same_repository(url, pr)) {
                return Err(format!("{} is not of the repository of this folder", pr.short()));
            }
            good(&ask(pr)?, &one.target).map(|names| names.contains(&one.check))
        });
        match all.collect::<Result<Vec<bool>, String>>() {
            Ok(all) if !all.is_empty() && all.iter().all(|good| *good) => passed.push((one.item.clone(), one.check.clone())),
            Ok(_) => {}
            Err(why) => unknown.push(format!("The check \"{}\" of {} is not known, so it did not pass: {why}", one.check, one.item)),
        }
    }
    (passed, unknown)
}

/// The checks with a good end of an open pull request to `target`.
pub fn good(view: &str, target: &str) -> Result<BTreeSet<String>, String> {
    let view: Value = serde_json::from_str(view.trim()).map_err(|e| format!("the answer of gh is not readable: {e}"))?;
    let (state, base, checks) = (view["state"].as_str(), view["baseRefName"].as_str(), view["statusCheckRollup"].as_array());
    let (Some(state), Some(base), Some(checks)) = (state, base, checks) else { return Err("the answer of gh has not the state, the branch and the checks".into()) };
    if state != "OPEN" || base != target {
        return Ok(BTreeSet::new());
    }
    let (mut good, mut bad) = (BTreeSet::new(), BTreeSet::new());
    for check in checks {
        let word = |field: &str| check[field].as_str().unwrap_or_default();
        // A commit status has `context` and `state`; a check run has the others.
        let (name, passed) = if check.get("context").is_some() { (word("context"), word("state") == "SUCCESS") } else { (word("name"), word("status") == "COMPLETED" && word("conclusion") == "SUCCESS") };
        if passed { good.insert(name.to_owned()) } else { bad.insert(name.to_owned()) };
    }
    // Two checks can have one name: then both must be good.
    Ok(&good - &bad)
}

fn same_repository(url: &str, pr: &PrRef) -> bool {
    let url = url.trim_end_matches('/').trim_end_matches(".git").replace(':', "/").to_lowercase();
    let path = format!("/{}/{}", pr.owner, pr.repo).to_lowercase();
    let host = url.strip_suffix(&path).unwrap_or_default().rsplit(['/', '@']).next().unwrap_or_default().to_owned();
    host == pr.server.to_lowercase()
}

#[cfg(test)]
mod tests {
    use canvas_model::todos::{Actor, Ctx, NewTodo, TodoOp};
    use canvas_model::works::keeper::queue::ItemRec;

    use super::*;
    use crate::works::testing::Temp;

    fn view(state: &str, base: &str, checks: &str) -> String {
        format!("{{\"state\":\"{state}\",\"baseRefName\":\"{base}\",\"statusCheckRollup\":[{checks}]}}")
    }

    const BUILD: &str = r#"{"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS"}"#;

    #[test]
    fn only_a_good_end_is_passed() {
        let names = |view: &str| good(view, "main").unwrap().into_iter().collect::<Vec<_>>();
        assert_eq!(names(&view("OPEN", "main", BUILD)), ["build"]);
        assert_eq!(names(&view("OPEN", "main", r#"{"context":"ci","state":"SUCCESS"},{"context":"old","state":"PENDING"}"#)), ["ci"]);
        for other in [view("MERGED", "main", BUILD), view("OPEN", "test", BUILD), view("OPEN", "main", ""), view("OPEN", "main", &format!("{BUILD},{}", BUILD.replace("SUCCESS", "FAILURE")))] {
            assert_eq!(names(&other), Vec::<String>::new(), "{other}");
        }
        for end in ["SKIPPED", "NEUTRAL", "CANCELLED", ""] {
            assert_eq!(names(&view("OPEN", "main", &BUILD.replace("SUCCESS", end))), Vec::<String>::new(), "{end}");
        }
        assert!(good("", "main").is_err() && good("{}", "main").is_err());
    }

    #[test]
    fn a_pull_request_of_another_repository_says_nothing() {
        let pr = PrRef::parse("https://github.com/octo/paint/pull/5").unwrap();
        for url in ["https://github.com/octo/paint.git", "git@github.com:octo/paint.git", "ssh://git@github.com/Octo/Paint"] {
            assert!(same_repository(url, &pr), "{url}");
        }
        for url in ["https://github.com/other/paint", "https://github.com/my-octo/paint", "https://example.com/octo/paint", "https://github.com.example.com/octo/paint", ""] {
            assert!(!same_repository(url, &pr), "{url}");
        }
    }

    #[test]
    fn what_is_not_known_did_not_pass() {
        let temp = Temp::new("passed");
        let mut book = TodoBook::default();
        let mut apply = |op: TodoOp| book.apply(op, &Actor::human(), &Ctx::at(1)).unwrap().created;
        apply(TodoOp::AddBoard { name: "Paint".into(), prefix: Some("PNT".into()), parent: None, groups: vec!["g1".into()], x: None, y: None });
        let id = apply(TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), title: "Merge the brush".into(), ..NewTodo::default() }))).unwrap();
        let mut state = KeeperState::default();
        let mut rec = ItemRec::default();
        rec.hint.action = Some(StandingAction::MergeAfter { target: "main".into(), check: "build".into() });
        state.items.insert(id.clone(), rec);
        let none = wanted(&state, &book);
        assert_eq!((none.len(), none[0].prs.len()), (1, 0));
        let ask = |_: &PrRef| Ok(view("OPEN", "main", BUILD));
        assert_eq!(look(&temp, &none, ask), (Vec::new(), Vec::new()), "no pull request");
        let one = [Wanted { prs: vec![PrRef::parse("octo/paint#5").unwrap()], ..none[0].clone() }];
        assert!(look(&temp, &one, ask).0.is_empty(), "no repository");
        if changes::git(&temp, &["init", "-q"]).is_err() {
            return;
        }
        changes::git(&temp, &["remote", "add", "origin", "https://github.com/octo/paint.git"]).unwrap();
        assert_eq!(look(&temp, &one, ask), (vec![(id, "build".into())], Vec::new()));
        let (passed, unknown) = look(&temp, &one, |_| Err("gh is not signed in".into()));
        assert!(passed.is_empty() && unknown[0].contains("not signed in"), "{unknown:?}");
    }
}
