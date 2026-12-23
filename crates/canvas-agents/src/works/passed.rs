//! Which checks of a pull request passed, for a standing approval "merge when
//! the checks pass" (`Facts::passed`), and what exactly an action works on
//! (`WorkItem::thing`), because a person's yes is for that alone. The program
//! of the forge says it, never a worker. What is not known did not pass, and
//! is no other thing either.
//!
//! A check counts only when each pull request of the step is open, belongs to the
//! repository of the group's folder or of an approved entry of `folders`, goes to
//! the approved branch, and has the named check with a good end. A check that was
//! left out did not pass.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use canvas_model::prs::{Host, PrRef};
use canvas_model::todos::TodoBook;
use canvas_model::works::keeper::lanes::Thing;
use canvas_model::works::keeper::standing::StandingAction;
use canvas_model::works::keeper::state::KeeperState;
use serde_json::Value;

use super::{args, changes};

/// The fields that [`good`] and [`thing`] read (`gh pr view --json`).
pub const FIELDS: &str = "state,baseRefName,headRefOid,statusCheckRollup";

/// A step that waits for a check, or whose action has a pull request.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub item: String,
    /// Empty: it waits for none.
    pub check: String,
    /// The branch.
    pub target: String,
    /// The step's own, or, when it has none, those of the steps before it.
    pub prs: Vec<PrRef>,
}

/// What the forge said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub passed: Vec<(String, String)>,
    /// By step, what its action works on.
    pub things: BTreeMap<String, Thing>,
    /// Why a check is not known.
    pub unknown: Vec<String>,
}

/// The open steps whose action needs a check or has a pull request.
pub fn wanted(state: &KeeperState, book: &TodoBook) -> Vec<Wanted> {
    let todo = |id: &str| book.todos.iter().find(|todo| todo.id == id);
    let of = |(id, rec): (&String, &canvas_model::works::keeper::queue::ItemRec)| {
        let (target, check) = match &rec.hint.action {
            Some(StandingAction::MergeAfter { target, check }) => (target.clone(), check.clone()),
            other if other.is_some() || rec.hint.publishes => Default::default(),
            _ => return None,
        };
        let step = todo(id).filter(|todo| todo.status.open())?;
        let prs = |todo: &canvas_model::todos::Todo| todo.pull_requests().into_iter().map(|(pr, _)| pr).collect::<Vec<_>>();
        let own = prs(step);
        let prs = if own.is_empty() { step.blocked_by().filter_map(todo).flat_map(prs).collect() } else { own };
        (!check.is_empty() || !prs.is_empty()).then(|| Wanted { item: id.clone(), check, target, prs })
    };
    state.items.iter().filter_map(of).collect()
}

/// The remotes of the group's folder and of the approved folders, and the folders
/// that cannot be read. The makers can work in a repository beside the group's
/// folder, which then has no git.
fn remotes(group: &Path, folders: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut urls, mut unread) = (Vec::new(), Vec::new());
    let all = [(".", Ok(group.to_owned()))].into_iter().chain(folders.iter().map(|name| (name.as_str(), args::listed(group, name))));
    for (name, folder) in all {
        match folder.and_then(|folder| changes::git(&folder, &["remote", "-v"])) {
            Ok(text) => urls.extend(text.lines().filter_map(|line| line.split_whitespace().nth(1)).map(str::to_owned)),
            Err(why) => unread.push(format!("{name}: {}", why.trim())),
        }
    }
    (urls, unread)
}

/// Asks one time for each pull request. `folders`: those of the approved file.
pub fn look(group: &Path, folders: &[String], wanted: &[Wanted], ask: impl Fn(&PrRef) -> Result<String, String>) -> Said {
    let mut said = Said::default();
    let mut views: BTreeMap<String, Result<String, String>> = BTreeMap::new();
    let mut ask = |pr: &PrRef| views.entry(format!("{} {}", pr.server, pr.short())).or_insert_with(|| ask(pr)).clone();
    let (urls, unread) = if wanted.iter().any(|one| !one.check.is_empty()) { remotes(group, folders) } else { Default::default() };
    for one in wanted {
        let views: Option<Vec<(String, String)>> = one.prs.iter().map(|pr| if pr.host == Host::GitHub { Some((pr.short(), ask(pr).ok()?)) } else { None }).collect();
        if let Some(thing) = views.and_then(|views| thing(&views)) {
            said.things.insert(one.item.clone(), thing);
        }
        if one.check.is_empty() {
            continue;
        }
        let all = one.prs.iter().map(|pr| {
            if pr.host != Host::GitHub {
                return Err(format!("the checks of {} cannot be read: only GitHub is known", pr.short()));
            }
            if !urls.iter().any(|url| same_repository(url, pr)) {
                let not_read = if unread.is_empty() { String::new() } else { format!(" (not read: {})", unread.join("; ")) };
                return Err(format!("{} is not of the repository of this folder or of an approved folder{not_read}", pr.short()));
            }
            good(&ask(pr)?, &one.target).map(|names| names.contains(&one.check))
        });
        match all.collect::<Result<Vec<bool>, String>>() {
            Ok(all) if !all.is_empty() && all.iter().all(|good| *good) => said.passed.push((one.item.clone(), one.check.clone())),
            Ok(_) => {}
            Err(why) => said.unknown.push(format!("The check \"{}\" of {} is not known, so it did not pass: {why}", one.check, one.item)),
        }
    }
    said
}

/// What the pull requests are now, from the answer for each. `None`: one of
/// them is not open or not readable, so nobody can say it.
fn thing(views: &[(String, String)]) -> Option<Thing> {
    let (mut thing, mut targets) = (Thing::default(), BTreeSet::new());
    for (name, view) in views {
        let view: Value = serde_json::from_str(view.trim()).ok()?;
        let (head, base) = (view["headRefOid"].as_str()?, view["baseRefName"].as_str()?);
        if view["state"].as_str() != Some("OPEN") {
            return None;
        }
        thing.pulls.insert(name.clone(), head.to_owned());
        targets.insert(base.to_owned());
        for check in view["statusCheckRollup"].as_array()? {
            let word = |field: &str| check[field].as_str().unwrap_or_default();
            // A check that somebody cancelled or left out says nothing about the work.
            let (name, end) = if check.get("context").is_some() { (word("context"), word("state")) } else { (word("name"), word("conclusion")) };
            if matches!(end, "FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED") {
                thing.failed.insert(name.to_owned());
            }
        }
    }
    thing.target = targets.into_iter().collect::<Vec<_>>().join(", ");
    thing.known().then_some(thing)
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
    use canvas_model::todos::{Actor, Ctx, Link, LinkKind, NewTodo, TodoOp};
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
    fn a_yes_is_for_what_the_forge_says_now() {
        let temp = Temp::new("thing");
        let step = |item: &str, prs: &[&str]| Wanted { item: item.into(), check: String::new(), target: String::new(), prs: prs.iter().map(|pr| PrRef::parse(pr).unwrap()).collect() };
        let open = |head: &str, checks: &str| view("OPEN", "main", checks).replacen('{', &format!("{{\"headRefOid\":\"{head}\","), 1);
        let bad = format!("{},{},{}", BUILD.replace("SUCCESS", "FAILURE"), BUILD.replace("SUCCESS", "CANCELLED").replace("build", "lint"), r#"{"context":"ci","state":"ERROR"}"#);
        let asked = std::cell::Cell::new(0);
        let ask = |pr: &PrRef| {
            asked.set(asked.get() + 1);
            match pr.number {
                5 => Ok(open("c5", &bad)),
                6 => Ok(open("c6", "")),
                7 => Ok(open("c7", "").replace("OPEN", "MERGED")),
                _ => Err("not found".into()),
            }
        };
        let both = ["octo/paint#5", "octo/paint#6"];
        let said = look(&temp, &[], &[step("A", &both), step("B", &both[1..]), step("C", &["octo/paint#6", "octo/paint#7"]), step("D", &["octo/paint#5", "octo/paint#8"])], ask);
        assert_eq!(said.things.keys().collect::<Vec<_>>(), ["A", "B"], "merged or not readable is not known");
        let thing = &said.things["A"];
        assert_eq!(thing.pulls, [("octo/paint#5".to_owned(), "c5".to_owned()), ("octo/paint#6".to_owned(), "c6".to_owned())].into());
        assert_eq!((thing.target.as_str(), thing.failed.iter().map(String::as_str).collect::<Vec<_>>()), ("main", vec!["build", "ci"]));
        assert!(asked.get() == 4 && said.passed.is_empty() && said.unknown.is_empty(), "one question for each: {}", asked.get());
    }

    #[test]
    fn a_step_that_only_says_it_publishes_is_looked_at_too() {
        let mut book = TodoBook::default();
        let mut apply = |op: TodoOp| book.apply(op, &Actor::human(), &Ctx::at(1)).unwrap().created;
        apply(TodoOp::AddBoard { name: "Paint".into(), prefix: Some("PNT".into()), parent: None, groups: vec!["g1".into()], x: None, y: None });
        let id = apply(TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), title: "Merge the brush".into(), ..NewTodo::default() }))).unwrap();
        book.todos[0].links.push(Link { kind: LinkKind::Pr, target: "https://github.com/octo/paint/pull/5".into(), title: String::new() });
        let mut state = KeeperState::default();
        state.items.insert(id.clone(), ItemRec::default());
        assert!(wanted(&state, &book).is_empty(), "it does nothing outside");
        state.items.get_mut(&id).unwrap().hint.publishes = true;
        let one = wanted(&state, &book);
        assert!(one.len() == 1 && one[0].check.is_empty() && one[0].prs[0].number == 5, "{one:?}");
        book.todos[0].links.clear();
        assert!(wanted(&state, &book).is_empty(), "no pull request, so no question to the forge");
    }

    #[test]
    fn the_repository_of_an_approved_folder_counts() {
        let temp = Temp::new("passed-folders");
        let (group, sub) = (temp.join("notes"), temp.join("notes").join("sub"));
        std::fs::create_dir_all(&sub).unwrap();
        for (name, url) in [("app", "https://github.com/octo/paint.git"), ("fork", "https://github.com/other/paint.git"), ("like", "https://github.com.example.com/octo/paint.git")] {
            let dir = temp.join(name);
            std::fs::create_dir(&dir).unwrap();
            changes::git(&dir, &["init", "-q"]).unwrap();
            changes::git(&dir, &["remote", "add", "origin", url]).unwrap();
        }
        let one = [Wanted { item: "A".into(), check: "build".into(), target: "main".into(), prs: vec![PrRef::parse("octo/paint#5").unwrap()] }];
        let said = |folders: &[&str]| look(&group, &folders.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>(), &one, |_| Ok(view("OPEN", "main", BUILD)));
        let yes = [("A".to_owned(), "build".to_owned())];
        assert_eq!(said(&["../app"]).passed, yes);
        assert_eq!(said(&["../gone", "../fork", "../app"]).passed, yes, "one that is not there takes nothing from the others");
        for folders in [&[][..], &["../fork"], &["../like"], &["../gone"], &["sub"]] {
            let said = said(folders);
            assert!(said.passed.is_empty() && said.unknown[0].contains("not of the repository"), "{folders:?}: {said:?}");
        }
        assert!(said(&["../gone"]).unknown[0].contains("not read: ") && said(&["../gone"]).unknown[0].contains("../gone"));
        // Not approved: a worker changed the folder for a link.
        #[cfg(unix)]
        {
            std::fs::remove_dir(&sub).unwrap();
            std::os::unix::fs::symlink(temp.join("app"), &sub).unwrap();
            assert!(said(&["sub"]).passed.is_empty());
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
        assert_eq!(look(&temp, &[], &none, ask), Said::default(), "no pull request");
        let one = [Wanted { prs: vec![PrRef::parse("octo/paint#5").unwrap()], ..none[0].clone() }];
        assert!(look(&temp, &[], &one, ask).passed.is_empty(), "no repository");
        if changes::git(&temp, &["init", "-q"]).is_err() {
            return;
        }
        changes::git(&temp, &["remote", "add", "origin", "https://github.com/octo/paint.git"]).unwrap();
        let said = look(&temp, &[], &one, ask);
        assert_eq!((said.passed, said.unknown), (vec![(id, "build".into())], Vec::new()));
        let Said { passed, unknown, things } = look(&temp, &[], &one, |_| Err("gh is not signed in".into()));
        assert!(passed.is_empty() && things.is_empty() && unknown[0].contains("not signed in"), "{unknown:?}");
    }
}
