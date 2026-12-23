//! What code sees of a maker's work: rules that changed, files that are gone,
//! how much is different, and changes outside the group's folder. A worker's
//! own words are not enough for that.
//!
//! The folder is looked at before the run and after it. Work of others at the
//! same time counts too: that asks a person once too often, never too seldom.
//! Only in a folder that the approved file calls shared a change counts when
//! the run did it for certain (`wrote.rs`); the rest is a line in the history.
//! What git ignores, and folders beside the repository, nobody sees: a page
//! that shows changes says it ([`canvas_model::works::UNSEEN_CHANGES`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use canvas_model::works::keeper::lanes::{RULE_FILES, Seen};
use canvas_model::works::keeper::spec::EngineFile;
use canvas_model::works::keeper::trust::files_to_hash;
use serde::{Deserialize, Serialize};

use super::wrote::{Wrote, one_form};
use super::{small, world};

const GIT_LIMIT: Duration = Duration::from_secs(60);
/// More changes than this are not compared.
const MAX_OUTPUT: usize = 16 << 20;
/// More files than this are not listed (a folder without git).
const MAX_FILES: usize = 50_000;
/// New files whose lines are counted, and their largest size.
const COUNTED: usize = 1_000;
const COUNTED_BYTES: u64 = 1 << 20;
/// Files of others that a line names.
const NAMED: usize = 5;

/// A folder at one moment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Shot {
    /// The content of the rules, by name; one that is not there is not in it.
    rules: BTreeMap<String, String>,
    /// The commit that the changes are counted from (`None`: no git).
    commit: Option<String>,
    /// Where the group's folder is in the repository (`""` or `site/`).
    prefix: String,
    /// Changed files: lines, and whether it is gone.
    changed: BTreeMap<String, (usize, bool)>,
    /// Files that git does not know; without git, all files.
    files: BTreeSet<String>,
}

impl Shot {
    /// The content of a file that must stay as it is.
    pub fn rule(&self, name: &str) -> Option<&String> {
        self.rules.get(name)
    }
}

/// What must stay as it is unless a person agrees.
pub fn rules(file: &EngineFile) -> Vec<String> {
    let mut names: BTreeSet<String> = files_to_hash(file, None).into_iter().chain(file.base.rules.iter().cloned()).collect();
    names.extend(file.more.stages.values().filter_map(|stage| stage.prompt.clone()).chain(file.more.planner.prompt.clone()));
    names.insert(format!(".canvas/{}", world::FILE));
    names.into_iter().collect()
}

/// `since`: the commit of the first look.
pub fn look(folder: &Path, rules: &[String], since: Option<&Shot>) -> Result<Shot, String> {
    let rules = world::hashes(folder, rules)?;
    let commit = match since {
        Some(since) => since.commit.clone(),
        None => git(folder, &["rev-parse", "--verify", "HEAD"]).ok().map(|text| text.trim().to_owned()),
    };
    let Some(commit) = commit else {
        let mut files = BTreeSet::new();
        list(folder, folder, &mut files)?;
        return Ok(Shot { rules, files, ..Shot::default() });
    };
    let prefix = git(folder, &["rev-parse", "--show-prefix"])?.trim_end_matches(['\n', '\r']).to_owned();
    let mut changed = BTreeMap::new();
    for line in git(folder, &["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--numstat", "-z", &commit, "--"])?.split('\0').filter(|line| !line.is_empty()) {
        let mut parts = line.splitn(3, '\t');
        // A binary file has `-` for its lines.
        let mut count = || parts.next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(1);
        let lines = count() + count();
        changed.insert(parts.next().ok_or("git gave a line without a file")?.to_owned(), (lines, false));
    }
    for name in git(folder, &["diff", "--no-ext-diff", "--no-renames", "--diff-filter=D", "--name-only", "-z", &commit, "--"])?.split('\0').filter(|name| !name.is_empty()) {
        changed.entry(name.to_owned()).or_insert((0, true)).1 = true;
    }
    // `:/`: the whole repository, with names from its top.
    let files = git(folder, &["ls-files", "--others", "--exclude-standard", "--full-name", "-z", "--", ":/"])?.split('\0').filter(|name| !name.is_empty()).map(str::to_owned).collect();
    Ok(Shot { rules, commit: Some(commit), prefix, changed, files })
}

/// Folders where others write, too, and what the run wrote itself.
#[derive(Debug, Default)]
pub struct Shared {
    pub folders: Vec<String>,
    pub wrote: Wrote,
}

impl Shared {
    /// Whether nobody can say that a change of this file is from the run.
    fn unsure(&self, folder: &Path, path: &Path) -> bool {
        !self.folders.is_empty() && !self.wrote.has(path) && self.folders.iter().any(|dir| one_form(path).starts_with(one_form(&folder.join(dir))))
    }
}

/// What is different after a run. `allowed`: folders outside the group's
/// folder that a person approved, from the group's folder.
pub fn compare(folder: &Path, before: &Shot, after: &Shot, allowed: &[String], shared: &Shared) -> Seen {
    let mut seen = Seen::default();
    for name in before.rules.keys().chain(after.rules.keys()).filter(|name| before.rules.get(*name) != after.rules.get(*name)) {
        if shared.unsure(folder, &folder.join(name)) {
            seen.unsure_rules.insert(name.clone(), after.rules.get(name).cloned().unwrap_or_default());
        } else {
            seen.changed_rules = true;
            if seen.rule_files.len() < RULE_FILES && !seen.rule_files.contains(name) {
                seen.rule_files.push(name.clone());
            }
        }
    }
    let top = top(folder, &after.prefix);
    let mut others: BTreeSet<&str> = BTreeSet::new();
    let mut touched: BTreeSet<&str> = BTreeSet::new();
    for name in before.changed.keys().chain(after.changed.keys()) {
        let (old, new) = (before.changed.get(name), after.changed.get(name));
        if old == new || touched.contains(name.as_str()) {
            continue;
        }
        if shared.unsure(folder, &top.join(name)) {
            others.insert(name);
            continue;
        }
        touched.insert(name);
        // One that was new in the folder and is in a commit now has its lines here.
        seen.changed_lines += old.map_or(0, |o| o.0).abs_diff(new.map_or(0, |n| n.0)).max(1);
        seen.deleted_files += usize::from(new.is_some_and(|n| n.1) && !old.is_some_and(|o| o.1));
    }
    let (theirs, new): (Vec<&String>, Vec<&String>) = after.files.difference(&before.files).partition(|name| shared.unsure(folder, &top.join(name)));
    others.extend(theirs.into_iter().map(String::as_str));
    for (n, name) in new.into_iter().enumerate() {
        touched.insert(name);
        seen.changed_lines += if n < COUNTED { lines(&top.join(name)) } else { 1 };
    }
    for name in before.files.difference(&after.files) {
        if shared.unsure(folder, &top.join(name)) {
            others.insert(name);
            continue;
        }
        touched.insert(name);
        // It can be in a commit now.
        seen.deleted_files += usize::from(!after.changed.get(name).is_some_and(|now| !now.1));
    }
    let allowed: Vec<PathBuf> = allowed.iter().map(|dir| plain(&folder.join(dir))).chain([plain(folder)]).collect();
    seen.outside_folder = after.commit.is_some() && touched.iter().any(|name| {
        let path = plain(&top.join(name));
        !allowed.iter().any(|dir| path.starts_with(dir))
    });
    seen.unsure = others.len();
    seen.unsure_files = others.into_iter().take(NAMED).map(str::to_owned).collect();
    seen
}

/// Nobody can say what the run changed, so a person looks at it.
pub fn unknown() -> Seen {
    Seen { unknown: true, changed_lines: usize::MAX, ..Seen::default() }
}

/// The top of the repository, from the place of the folder in it.
fn top(folder: &Path, prefix: &str) -> PathBuf {
    prefix.split('/').filter(|part| !part.is_empty()).fold(folder.to_owned(), |mut dir, _| {
        dir.pop();
        dir
    })
}

/// Without `..` and `.`, by its words only.
pub(super) fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

fn lines(path: &Path) -> usize {
    match std::fs::metadata(path) {
        Ok(meta) if meta.len() <= COUNTED_BYTES => std::fs::read(path).map_or(1, |bytes| bytes.iter().filter(|b| **b == b'\n').count().max(1)),
        _ => 1,
    }
}

fn list(top: &Path, dir: &Path, files: &mut BTreeSet<String>) -> Result<(), String> {
    let cannot = |e: std::io::Error| format!("{} cannot be read: {e}", dir.display());
    for entry in std::fs::read_dir(dir).map_err(cannot)? {
        let entry = entry.map_err(cannot)?;
        let path = entry.path();
        if entry.file_type().map_err(cannot)?.is_dir() {
            list(top, &path, files)?;
        } else {
            files.insert(path.strip_prefix(top).unwrap_or(&path).to_string_lossy().replace('\\', "/"));
        }
        if files.len() > MAX_FILES {
            return Err(format!("{} has more than {MAX_FILES} files and no git", top.display()));
        }
    }
    Ok(())
}

pub(super) fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let exe = crate::service::find_on_path(&canvas_sys::host::exe_name("git")).ok_or("git was not found")?;
    // A look takes no lock away from a worker and starts no program of the repository.
    let program: Vec<String> = [exe.to_string_lossy().into_owned()].into_iter().chain(["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "core.quotePath=false"].iter().chain(args).map(|arg| (*arg).to_owned())).collect();
    small::whole(&program, folder, GIT_LIMIT, MAX_OUTPUT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn see(folder: &Path, work: impl FnOnce()) -> Seen {
        let rules = [String::from("RULES.md")];
        let before = look(folder, &rules, None).unwrap();
        work();
        let after = look(folder, &rules, Some(&before)).unwrap();
        compare(folder, &before, &after, &["../assets".into()], &Shared::default())
    }

    /// A repository with the group's folder `site`, and work that somebody
    /// left in it.
    fn repository(name: &str) -> (Temp, PathBuf) {
        let temp = Temp::new(name);
        let site = temp.join("site");
        for (file, text) in [("site/RULES.md", "a\n"), ("site/a.txt", "1\n2\n"), ("site/b.txt", "1\n"), ("other/c.txt", "1\n"), ("assets/d.txt", "1\n")] {
            write(temp.join(file), text);
        }
        for args in [&["init", "-q"][..], &["add", "."], &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "one"]] {
            git(&temp, args).unwrap();
        }
        write(temp.join("other/left.txt"), "1\n");
        (temp, site)
    }

    #[test]
    fn work_in_the_folder_is_counted_and_nothing_else_is_said() {
        let (_temp, site) = repository("changes-in");
        assert_eq!(see(&site, || {}), Seen::default());
        let seen = see(&site, || {
            write(site.join("a.txt"), "1\n2\n3\n");
            write(site.join("new.txt"), "1\n2\n");
        });
        assert_eq!(seen, Seen { changed_lines: 3, ..Seen::default() });
    }

    #[test]
    fn rules_deleted_files_and_places_outside_are_seen() {
        let (temp, site) = repository("changes-hard");
        let seen = see(&site, || write(site.join("RULES.md"), "b\n"));
        assert_eq!((seen.changed_rules, seen.rule_files), (true, vec!["RULES.md".to_owned()]));
        assert_eq!(see(&site, || std::fs::remove_file(site.join("b.txt")).unwrap()).deleted_files, 1);
        assert!(!see(&site, || write(temp.join("assets/new.txt"), "1\n")).outside_folder, "approved");
        assert!(see(&site, || write(temp.join("other/new.txt"), "1\n")).outside_folder);
        assert!(see(&site, || write(temp.join("other/c.txt"), "2\n")).outside_folder);
        // Also when the worker made a commit of it.
        let seen = see(&site, || {
            std::fs::remove_file(site.join("a.txt")).unwrap();
            git(&temp, &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "-a", "-m", "two"]).unwrap();
        });
        assert_eq!(seen.deleted_files, 1);
    }

    #[test]
    fn in_a_shared_folder_only_the_work_of_the_run_counts() {
        let temp = Temp::new("changes-shared");
        for name in ["mine.md", "theirs.md", "own/tree.md"] {
            write(temp.join(name), "1\n2\n");
        }
        let shot = |files: &[&str], rule: &str| Shot { rules: [("GOALS.md".to_owned(), rule.to_owned())].into(), files: files.iter().map(|f| (*f).to_owned()).collect(), ..Shot::default() };
        let (before, after) = (shot(&["gone.md", "lost.md"], "a"), shot(&["mine.md", "theirs.md", "own/tree.md"], "b"));
        let see = |folders: &[&str], wrote: &[&str]| compare(&temp, &before, &after, &[], &Shared { folders: folders.iter().map(|f| (*f).to_owned()).collect(), wrote: Wrote::of(&wrote.iter().map(|f| temp.join(f)).collect::<Vec<_>>()) });
        // Nothing is shared: all counts, as always.
        let all = see(&[], &[]);
        assert_eq!((all.changed_rules, all.changed_lines, all.deleted_files, all.unsure), (true, 6, 2, 0));
        // What the run did counts in full, also a rule and a deleted file.
        let some = see(&["."], &["mine.md", "gone.md"]);
        assert_eq!((some.changed_rules, some.changed_lines, some.deleted_files, some.unsure), (false, 2, 1, 3));
        assert_eq!((some.unsure_files, some.unsure_rules), (["lost.md", "own/tree.md", "theirs.md"].map(String::from).to_vec(), [("GOALS.md".to_owned(), "b".to_owned())].into()));
        assert!(see(&["."], &["GOALS.md"]).changed_rules);
        // Only that folder is shared.
        let part = see(&["own"], &[]);
        assert_eq!((part.changed_rules, part.changed_lines, part.deleted_files, part.unsure), (true, 4, 2, 1));
    }

    #[test]
    fn a_folder_without_git_still_shows_what_is_gone() {
        let temp = Temp::new("changes-plain");
        // The folder of the test can be in a repository of its own.
        let shot = |files: &[&str]| Shot { files: files.iter().map(|f| (*f).to_owned()).collect(), ..Shot::default() };
        let seen = compare(&temp, &shot(&["a", "b"]), &shot(&["b", "c"]), &[], &Shared::default());
        assert_eq!((seen.deleted_files, seen.outside_folder), (1, false));
        write(temp.join("x/y.txt"), "1\n");
        let mut files = BTreeSet::new();
        list(&temp, &temp, &mut files).unwrap();
        assert_eq!(files.into_iter().collect::<Vec<_>>(), ["x/y.txt"]);
    }
}
