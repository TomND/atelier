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
use canvas_model::todos::{Status, Todo, TodoBook};
use canvas_model::works::keeper::lanes::{CheckIs, PullIs, Thing};
use canvas_model::works::keeper::standing::StandingAction;
use canvas_model::works::keeper::state::KeeperState;
use serde_json::Value;

use super::{args, changes};

/// The fields that [`check`] and [`thing`] read (`gh pr view --json`).
pub const FIELDS: &str = "state,baseRefName,headRefOid,statusCheckRollup";

/// A step that waits for a check, or whose action has a pull request.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub item: String,
    /// A refusal needs an answer newer than the run, even for the same URL.
    pub refused_at: Option<u64>,
    /// Empty: it waits for none.
    pub check: String,
    /// The branch.
    pub target: String,
    /// The step's own, or, when it has none, those of the steps before it
    /// ([`before`]).
    pub prs: Vec<PrRef>,
}

/// What the forge said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub passed: Vec<(String, String)>,
    /// By step, what its action works on.
    pub things: BTreeMap<String, Thing>,
    /// By step, how its pull requests are.
    pub forge: BTreeMap<String, PullIs>,
    /// By step, how it is with a check that did not pass.
    pub checks: BTreeMap<String, CheckIs>,
    /// Why a check is not known, or can never pass here.
    pub unknown: Vec<String>,
}

impl Said {
    /// Only what it says of these steps: another step has a new question, and
    /// the answers for the others are as good as before.
    pub fn of(&self, same: impl Fn(&str) -> bool) -> Said {
        let mut said = self.clone();
        said.passed.retain(|(item, _)| same(item));
        said.things.retain(|item, _| same(item));
        said.forge.retain(|item, _| same(item));
        said.checks.retain(|item, _| same(item));
        said
    }
}

/// The open steps whose action needs a check or has a pull request.
pub fn wanted(state: &KeeperState, book: &TodoBook) -> Vec<Wanted> {
    let todo = |id: &str| book.todos.iter().find(|todo| todo.id == id);
    let of = |(id, rec): (&String, &canvas_model::works::keeper::queue::ItemRec)| {
        let (target, check) = match &rec.hint.action {
            Some(StandingAction::MergeAfter { target, check }) => (target.clone(), check.clone()),
            other if other.is_some() || rec.hint.publishes => Default::default(),
            // An imported step may have only its own PR, with no named action.
            // Never infer completion from the PR of a prerequisite in that case.
            None if todo(id).is_some_and(|t| t.status.open() && t.body.contains("<!-- old task:") && !t.pull_requests().is_empty()) => Default::default(),
            _ => return None,
        };
        let step = todo(id).filter(|todo| todo.status.open())?;
        let prs = |todo: &canvas_model::todos::Todo| todo.pull_requests().into_iter().map(|(pr, _)| pr).collect::<Vec<_>>();
        let own = prs(step);
        let prs = if own.is_empty() { before(book, step).into_iter().flat_map(prs).collect() } else { own };
        (!check.is_empty() || !prs.is_empty()).then(|| Wanted { item: id.clone(), refused_at: rec.look.as_ref().map(|look| look.2), check, target, prs })
    };
    state.items.iter().filter_map(of).collect()
}

/// The steps before a merge: those that it needs, and, while the pull request of
/// one of them is open, the steps before that one with an open pull request too.
fn before<'a>(book: &'a TodoBook, step: &'a Todo) -> Vec<&'a Todo> {
    let todo = |id: &str| book.todos.iter().find(|todo| todo.id == id);
    let open = |todo: &Todo| todo.status == Status::InReview && !todo.pending_prs().is_empty();
    // One that is closed without its merge is not to be merged any more.
    let mut all: Vec<&Todo> = step.blocked_by().filter_map(todo).filter(|todo| !todo.status.closed() || todo.pending_prs().is_empty()).collect();
    let mut at = 0;
    while let Some(one) = all.get(at).copied() {
        at += 1;
        if open(one) {
            let more: Vec<&Todo> = one.blocked_by().filter_map(todo).filter(|todo| open(todo) && !all.iter().any(|known| known.id == todo.id)).collect();
            all.extend(more);
        }
    }
    all
}

/// The repositories of the group's folder and of the approved folders. The makers can work in a repository beside the group's
/// folder, which then has no git.
#[derive(Default)]
struct Remotes {
    urls: Vec<String>,
    /// Folders without a remote that can be read, and why.
    without: Vec<String>,
    /// One of them can have a repository all the same.
    unread: bool,
}

fn remotes(group: &Path, folders: &[String]) -> Remotes {
    let mut found = Remotes::default();
    // Only a look at each folder above it says that there is no git.
    let no_git = |folder: &Path| folder.is_dir() && folder.ancestors().all(|dir| dir.join(".git").try_exists().is_ok_and(|there| !there));
    let all = [(".", Ok(group.to_owned()))].into_iter().chain(folders.iter().map(|name| (name.as_str(), args::listed(group, name))));
    for (name, folder) in all {
        let why = match folder {
            Ok(folder) if no_git(&folder) => "no git".to_owned(),
            Ok(folder) => match changes::git(&folder, &["remote", "-v"]) {
                Ok(text) => {
                    found.urls.extend(text.lines().filter_map(|line| line.split_whitespace().nth(1)).map(str::to_owned));
                    continue;
                }
                Err(why) => {
                    found.unread = true;
                    why
                }
            },
            Err(why) => {
                found.unread = true;
                why
            }
        };
        found.without.push(format!("{name}: {}", why.trim()));
    }
    found
}

/// Asks one time for each pull request. `folders`: those of the approved file.
pub fn look(group: &Path, folders: &[String], wanted: &[Wanted], ask: impl Fn(&PrRef) -> Result<String, String>) -> Said {
    let mut said = Said::default();
    let mut views: BTreeMap<String, Result<String, String>> = BTreeMap::new();
    let mut ask = |pr: &PrRef| views.entry(format!("{} {}", pr.server, pr.short())).or_insert_with(|| ask(pr)).clone();
    let here = if wanted.iter().any(|one| !one.check.is_empty()) { remotes(group, folders) } else { Default::default() };
    for one in wanted {
        let views: Option<Vec<(String, String)>> = one.prs.iter().map(|pr| if pr.host == Host::GitHub { Some((pr.short(), ask(pr).ok()?)) } else { None }).collect();
        if let Some(views) = views {
            said.things.extend(thing(&views).map(|thing| (one.item.clone(), thing)));
            // Another repository says nothing about the work of a merge that waits for a check.
            if one.check.is_empty() || one.prs.iter().all(|pr| here.urls.iter().any(|url| same_repository(url, pr))) {
                let is = forge(&views);
                if is != PullIs::Unknown {
                    said.forge.insert(one.item.clone(), is);
                }
            }
        }
        if one.check.is_empty() {
            continue;
        }
        // (how it is, what Health says of it)
        let mut wrong: Vec<(CheckIs, Option<String>)> = Vec::new();
        for pr in &one.prs {
            if pr.host != Host::GitHub {
                wrong.push((CheckIs::Failed("cannot pass: only pull requests on GitHub are known".into()), Some(format!("the checks of {} cannot be read: only GitHub is known", pr.short()))));
                continue;
            }
            if !here.urls.iter().any(|url| same_repository(url, pr)) {
                let without = if here.without.is_empty() { String::new() } else { format!(" (without a remote: {})", here.without.join("; ")) };
                let is = if here.unread { CheckIs::Unknown } else { CheckIs::Failed("cannot pass: the pull request is of another repository".into()) };
                wrong.push((is, Some(format!("{} is not of the repository of this folder or of an approved folder{without}", pr.short()))));
                continue;
            }
            match ask(pr).and_then(|view| check(&view, &one.target, &one.check)) {
                Ok(None) => {}
                Ok(Some(is)) => wrong.push((is, None)),
                Err(why) => wrong.push((CheckIs::Unknown, Some(why))),
            }
        }
        said.unknown.extend(wrong.iter().filter_map(|(_, why)| why.as_ref()).map(|why| format!("The check \"{}\" of {} is not known, so it did not pass: {why}", one.check, one.item)));
        // What waiting does not help comes first.
        let first = wrong.iter().map(|(is, _)| is).min_by_key(|is| match is {
            CheckIs::Failed(_) => 0,
            CheckIs::Unknown => 1,
            CheckIs::Pending => 2,
        });
        if one.prs.is_empty() || first.is_none() && !said.things.contains_key(&one.item) {
            said.checks.insert(one.item.clone(), CheckIs::Unknown);
        } else if let Some(is) = first {
            said.checks.insert(one.item.clone(), is.clone());
        } else {
            said.passed.push((one.item.clone(), one.check.clone()));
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
        if view["state"].as_str() != Some("OPEN") || head.trim().is_empty() || base.trim().is_empty() {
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

/// How all pull requests of a step are together.
fn forge(views: &[(String, String)]) -> PullIs {
    let read = |view: &String| {
        let view: Value = serde_json::from_str(view.trim()).ok()?;
        Some((view["state"].as_str()?.to_owned(), view["baseRefName"].as_str().unwrap_or_default().to_owned()))
    };
    let Some(all) = views.iter().map(|(_, view)| read(view)).collect::<Option<Vec<_>>>() else { return PullIs::Unknown };
    let some = |state: &str| all.iter().any(|(one, _)| one == state);
    let merged = !all.is_empty() && all.iter().all(|(state, _)| state == "MERGED");
    if some("CLOSED") {
        PullIs::Closed
    } else if some("OPEN") {
        PullIs::Open
    } else if merged {
        let to = &all[0].1;
        PullIs::Merged(if all.iter().all(|(_, one)| one == to) { to.clone() } else { String::new() })
    } else {
        PullIs::Unknown
    }
}

/// How it is with the check `name` of an open pull request to `target`; `None`:
/// it has a good end.
pub fn check(view: &str, target: &str, name: &str) -> Result<Option<CheckIs>, String> {
    let view: Value = serde_json::from_str(view.trim()).map_err(|e| format!("the answer of gh is not readable: {e}"))?;
    let (state, base, checks) = (view["state"].as_str(), view["baseRefName"].as_str(), view["statusCheckRollup"].as_array());
    let (Some(state), Some(base), Some(checks)) = (state, base, checks) else { return Err("the answer of gh has not the state, the branch and the checks".into()) };
    let failed = |why: &str| Ok(Some(CheckIs::Failed(why.into())));
    match state {
        "OPEN" => {}
        "MERGED" => return failed("cannot pass: the pull request is merged"),
        _ => return failed("cannot pass: the pull request is closed"),
    }
    if base != target {
        return failed("cannot pass: the pull request goes to another branch");
    }
    let (mut good, mut waits) = (false, false);
    for check in checks {
        let word = |field: &str| check[field].as_str().unwrap_or_default();
        // A commit status has `context` and `state`; a check run has the others.
        let status = check.get("context").is_some();
        if name != if status { word("context") } else { word("name") } {
            continue;
        }
        let end = match (status, word("status")) {
            (true, _) => word("state"),
            (false, "COMPLETED") => word("conclusion"),
            _ => "PENDING",
        };
        // Two checks can have one name: then both must be good.
        match end {
            "SUCCESS" => good = true,
            "PENDING" | "EXPECTED" => waits = true,
            "CANCELLED" => return failed("was cancelled"),
            "SKIPPED" | "NEUTRAL" => return failed("was left out"),
            "TIMED_OUT" => return failed("took too long"),
            _ => return failed("failed"),
        }
    }
    // One that is not in the list yet can still come.
    Ok((waits || !good).then_some(CheckIs::Pending))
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
        let is = |view: &str, name: &str| check(view, "main", name).unwrap();
        let failed = |why: &str| Some(CheckIs::Failed(why.into()));
        assert_eq!(is(&view("OPEN", "main", BUILD), "build"), None);
        let two = view("OPEN", "main", r#"{"context":"ci","state":"SUCCESS"},{"context":"old","state":"PENDING"},{"context":"bad","state":"ERROR"}"#);
        assert_eq!([is(&two, "ci"), is(&two, "old"), is(&two, "bad"), is(&two, "build")], [None, Some(CheckIs::Pending), failed("failed"), Some(CheckIs::Pending)]);
        assert_eq!(is(&view("OPEN", "main", &BUILD.replace("COMPLETED", "IN_PROGRESS").replace("SUCCESS", "")), "build"), Some(CheckIs::Pending));
        for (view, why) in [
            (view("MERGED", "main", BUILD), "cannot pass: the pull request is merged"),
            (view("CLOSED", "main", BUILD), "cannot pass: the pull request is closed"),
            (view("OPEN", "test", BUILD), "cannot pass: the pull request goes to another branch"),
            (view("OPEN", "main", &format!("{BUILD},{}", BUILD.replace("SUCCESS", "FAILURE"))), "failed"),
        ] {
            assert_eq!(is(&view, "build"), failed(why), "{view}");
        }
        for (end, why) in [("SKIPPED", "was left out"), ("NEUTRAL", "was left out"), ("CANCELLED", "was cancelled"), ("TIMED_OUT", "took too long"), ("", "failed")] {
            assert_eq!(is(&view("OPEN", "main", &BUILD.replace("SUCCESS", end)), "build"), failed(why), "{end}");
        }
        assert!(check("", "main", "build").is_err() && check("{}", "main", "build").is_err());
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
        let step = |item: &str, prs: &[&str]| Wanted { item: item.into(), refused_at: None, check: String::new(), target: String::new(), prs: prs.iter().map(|pr| PrRef::parse(pr).unwrap()).collect() };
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
    fn a_hand_that_merged_or_closed_a_pull_request_is_seen() {
        let temp = Temp::new("forge");
        changes::git(&temp, &["init", "-q"]).unwrap();
        changes::git(&temp, &["remote", "add", "origin", "https://github.com/octo/paint.git"]).unwrap();
        let ask = |pr: &PrRef| match pr.number {
            1 => Ok(view("OPEN", "main", "")),
            2 => Ok(view("MERGED", "main", "")),
            3 => Ok(view("MERGED", "next", "")),
            4 => Ok(view("CLOSED", "main", "")),
            5 => Ok("{}".to_owned()),
            6 => Ok(view("DRAFT", "main", "")),
            _ => Err("no answer".into()),
        };
        let is = |check: &str, prs: &[&str]| {
            let one = Wanted { item: "A".into(), refused_at: None, check: check.into(), target: "main".into(), prs: prs.iter().map(|pr| PrRef::parse(pr).unwrap()).collect() };
            look(&temp, &[], &[one], ask).forge.remove("A").unwrap_or_default()
        };
        for check in ["", "build"] {
            for (numbers, wanted) in [
                (&[1][..], PullIs::Open),
                (&[2], PullIs::Merged("main".into())),
                (&[2, 3], PullIs::Merged(String::new())),
                (&[2, 1], PullIs::Open),
                (&[2, 1, 4], PullIs::Closed),
                (&[4, 7], PullIs::Unknown),
                (&[2, 5], PullIs::Unknown),
                (&[2, 6], PullIs::Unknown),
                (&[], PullIs::Unknown),
            ] {
                let prs: Vec<String> = numbers.iter().map(|n| format!("octo/paint#{n}")).collect();
                assert_eq!(is(check, &prs.iter().map(String::as_str).collect::<Vec<_>>()), wanted, "{check} {numbers:?}");
            }
        }
        assert_eq!((is("build", &["other/paint#2"]), is("", &["other/paint#2"])), (PullIs::Unknown, PullIs::Merged("main".into())));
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
        book.todos[0].body = "<!-- old task: {} -->".into();
        assert_eq!(wanted(&state, &book)[0].prs[0].number, 5, "an imported step can already be merged");
        book.todos[0].body.clear();
        state.items.get_mut(&id).unwrap().hint.publishes = true;
        let one = wanted(&state, &book);
        assert!(one.len() == 1 && one[0].check.is_empty() && one[0].prs[0].number == 5, "{one:?}");
        // The worker reported a refusal. The same pull request may now have
        // another head: neither a cached nor an in-flight answer counts.
        state.items.get_mut(&id).unwrap().look = Some((Thing::default(), "refused".into(), 100));
        let after = wanted(&state, &book);
        assert_ne!(one, after, "ask the forge again after the refusal");
        state.items.get_mut(&id).unwrap().look = Some((Thing::default(), "refused".into(), 200));
        assert_ne!(after, wanted(&state, &book), "each refusal needs its own look");
        book.todos[0].links.clear();
        assert!(wanted(&state, &book).is_empty(), "no pull request, so no question to the forge");
    }

    #[test]
    fn a_merge_has_the_open_pull_requests_of_all_steps_before_it() {
        let mut book = TodoBook::default();
        let mut apply = |op: TodoOp| book.apply(op, &Actor::human(), &Ctx::at(1)).unwrap().created;
        apply(TodoOp::AddBoard { name: "Paint".into(), prefix: Some("PNT".into()), parent: None, groups: vec!["g1".into()], x: None, y: None });
        // Each step needs the one before it; the merge names only the last one.
        let ids = ["Old", "First", "Second", "Merge"].map(|title| apply(TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), title: title.into(), ..NewTodo::default() }))).unwrap());
        for n in 1..4 {
            book.todos[n].relations.push(canvas_model::todos::Relation { kind: canvas_model::todos::RelKind::BlockedBy, id: ids[n - 1].clone() });
        }
        for (n, status) in [(0, Status::Done), (1, Status::InReview), (2, Status::InReview)] {
            book.todos[n].status = status;
            book.todos[n].links.push(Link { kind: LinkKind::Pr, target: format!("https://github.com/octo/paint/pull/{n}"), title: String::new() });
        }
        let mut state = KeeperState::default();
        state.items.entry(ids[3].clone()).or_default().hint.publishes = true;
        let numbers = |book: &TodoBook| wanted(&state, book)[0].prs.iter().map(|pr| pr.number).collect::<Vec<_>>();
        assert_eq!(numbers(&book), [2, 1]);
        // Merged work that a finished step needed is no part of it, and neither
        // is work that somebody closed without its merge.
        book.todos[1].status = Status::Done;
        assert_eq!(numbers(&book), [2]);
        book.todos[2].status = Status::Canceled;
        assert!(wanted(&state, &book).is_empty());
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
        let one = [Wanted { item: "A".into(), refused_at: None, check: "build".into(), target: "main".into(), prs: vec![PrRef::parse("octo/paint#5").unwrap()] }];
        for head in [None, Some(""), Some("  ")] {
            let missing = look(&group, &["../app".into()], &one, |_| {
                let mut answer: Value = serde_json::from_str(&view("OPEN", "main", BUILD)).unwrap();
                answer["headRefOid"] = head.into();
                Ok(answer.to_string())
            });
            assert!(missing.passed.is_empty() && missing.things.is_empty());
            assert_eq!(missing.checks["A"], CheckIs::Unknown);
        }
        let said = |folders: &[&str]| look(&group, &folders.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>(), &one, |_| Ok(view("OPEN", "main", BUILD).replacen('{', r#"{"headRefOid":"c1","#, 1)));
        let yes = [("A".to_owned(), "build".to_owned())];
        assert_eq!(said(&["../app"]).passed, yes);
        assert_eq!(said(&["../gone", "../fork", "../app"]).passed, yes, "one that is not there takes nothing from the others");
        for folders in [&[][..], &["../fork"], &["../like"], &["../gone"], &["sub"]] {
            let said = said(folders);
            assert!(said.passed.is_empty() && said.unknown[0].contains("not of the repository"), "{folders:?}: {said:?}");
            // A folder that cannot be read can be the right one.
            let known = !folders.contains(&"../gone");
            assert_eq!(matches!(said.checks["A"], CheckIs::Failed(_)), known, "{folders:?}: {said:?}");
        }
        assert!(said(&["../gone"]).unknown[0].contains("../gone"));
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
        let ask = |_: &PrRef| Ok(view("OPEN", "main", BUILD).replacen('{', r#"{"headRefOid":"c1","#, 1));
        assert_eq!(look(&temp, &[], &none, ask), Said { checks: [(id.clone(), CheckIs::Unknown)].into(), ..Said::default() }, "no pull request");
        let one = [Wanted { prs: vec![PrRef::parse("octo/paint#5").unwrap()], ..none[0].clone() }];
        assert!(look(&temp, &[], &one, ask).passed.is_empty(), "no repository");
        if changes::git(&temp, &["init", "-q"]).is_err() {
            return;
        }
        changes::git(&temp, &["remote", "add", "origin", "https://github.com/octo/paint.git"]).unwrap();
        let said = look(&temp, &[], &one, ask);
        assert_eq!((said.passed, said.unknown), (vec![(id, "build".into())], Vec::new()));
        let Said { passed, unknown, things, checks, forge } = look(&temp, &[], &one, |_| Err("gh is not signed in".into()));
        assert!(passed.is_empty() && things.is_empty() && forge.is_empty() && unknown[0].contains("not signed in"), "{unknown:?}");
        assert_eq!(checks.values().collect::<Vec<_>>(), [&CheckIs::Unknown]);
        // One that waiting does not help says more than one that runs.
        let both = [Wanted { prs: ["octo/paint#5", "octo/paint#6"].map(|pr| PrRef::parse(pr).unwrap()).into(), ..one[0].clone() }];
        let said = look(&temp, &[], &both, |pr| Ok(view("OPEN", "main", &if pr.number == 5 { String::new() } else { BUILD.replace("SUCCESS", "FAILURE") })));
        assert_eq!((said.checks.into_values().collect::<Vec<_>>(), said.passed.len()), (vec![CheckIs::Failed("failed".into())], 0));
    }
}
