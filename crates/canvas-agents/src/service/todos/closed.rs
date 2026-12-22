//! The file of what left a canvas's todo book (`closed.jsonl`, written by
//! [`super::upkeep`]): one page of it, one todo, or a family to open again.
//!
//! The file only grows, and it can be large. So it is never held whole: the
//! place of the newest line of each todo is kept in memory, only what was
//! added is read for it, and a page reads at most [`PAGE_BYTES`] of lines.
//! Nothing here takes the lock of the todo book.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use canvas_model::todos::{ClosedPage, ClosedTodo, Todo, TodoBook, same_id};
use serde::Deserialize;

use super::super::lock;
use crate::todos_cli::{LEFT, mentions, todos_dir};

/// Todos on one page.
const PAGE: usize = 50;
/// Bytes of lines that one page reads (a search with few results ends there;
/// the next page goes on).
const PAGE_BYTES: u64 = 4 * 1024 * 1024;
/// Parents above one todo that are looked at (a circle ends).
const MAX_CHAIN: usize = 50;

/// The start of a line: enough to find it again.
#[derive(Deserialize)]
struct Head {
    id: String,
    #[serde(default)]
    parent: Option<String>,
}

#[derive(Clone, Debug)]
struct Line {
    at: u64,
    len: u64,
    id: String,
    parent: Option<String>,
}

/// Where the newest line of each todo is in one file.
#[derive(Default)]
struct Index {
    path: PathBuf,
    /// The file was read up to here (the end of a line).
    end: u64,
    lines: BTreeMap<u64, Line>,
    newest: HashMap<String, u64>,
}

/// The files looked at last (one for each canvas), the newest at the end.
static HELD: Mutex<Vec<Index>> = Mutex::new(Vec::new());
const MAX_HELD: usize = 8;

impl Index {
    /// Reads what was added since the last time.
    fn follow(&mut self, file: &mut File) -> std::io::Result<()> {
        if file.metadata()?.len() < self.end {
            *self = Index { path: std::mem::take(&mut self.path), ..Index::default() };
        }
        file.seek(SeekFrom::Start(self.end))?;
        let (mut reader, mut line) = (BufReader::with_capacity(1 << 18, file), Vec::new());
        loop {
            line.clear();
            let len = reader.read_until(b'\n', &mut line)? as u64;
            // The last line is being written, or a crash cut it off.
            if line.last() != Some(&b'\n') {
                return Ok(());
            }
            let at = self.end;
            self.end += len;
            let Ok(Head { id, parent }) = serde_json::from_slice(&line) else { continue };
            if let Some(older) = self.newest.insert(id.clone(), at) {
                self.lines.remove(&older);
            }
            self.lines.insert(at, Line { at, len, id, parent });
        }
    }
}

/// Whether the file ends within a line.
pub(super) fn is_cut(file: &mut File) -> std::io::Result<bool> {
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    Ok(last != *b"\n")
}

fn read(file: &mut File, line: &Line) -> Result<Todo> {
    let mut bytes = vec![0; line.len as usize];
    file.seek(SeekFrom::Start(line.at))?;
    file.read_exact(&mut bytes)?;
    let todo: Todo = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(todo.id == line.id, "another file is there now");
    Ok(todo)
}

/// `f` with the index as the file is now; a file that was replaced by another
/// one is read from its start. `None`: nothing left the book of this canvas.
fn with_index<R>(home: &Path, canvas: &str, f: impl Fn(&Index, &mut File) -> Result<R>) -> Result<Option<R>> {
    let path = todos_dir(home, canvas).join(LEFT);
    let told = || format!("cannot read {}", path.display());
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(told),
    };
    let mut held = lock(&HELD);
    let mut again = false;
    loop {
        let known = held.iter().position(|i| i.path == path).map(|at| held.remove(at)).filter(|_| !again);
        let mut index = known.unwrap_or_else(|| Index { path: path.clone(), ..Index::default() });
        index.follow(&mut file).with_context(told)?;
        let result = f(&index, &mut file);
        if held.len() >= MAX_HELD {
            held.remove(0);
        }
        held.push(index);
        match result {
            Err(_) if !again => again = true,
            other => return other.map(Some).with_context(told),
        }
    }
}

/// The page before `before`, the newest first.
pub(crate) fn page(home: &Path, canvas: &str, find: &str, before: Option<u64>) -> Result<ClosedPage> {
    // Each word somewhere in its text, or it is directly under what the word names.
    let find = find.to_lowercase();
    let found = |todo: &Todo| find.split_whitespace().all(|word| mentions(todo, word) || todo.parent.as_deref().is_some_and(|p| same_id(p, word)));
    let page = with_index(home, canvas, |index, file| {
        let (mut page, mut bytes, mut last) = (ClosedPage::default(), 0, None);
        for line in index.lines.range(..before.unwrap_or(u64::MAX)).rev().map(|(_, line)| line) {
            if page.todos.len() >= PAGE || bytes >= PAGE_BYTES {
                page.next = last;
                break;
            }
            (bytes, last) = (bytes + line.len, Some(line.at));
            let todo = read(file, line)?;
            if found(&todo) {
                page.todos.push(todo.brief());
            }
        }
        Ok(page)
    })?;
    Ok(page.unwrap_or_default())
}

/// The todo `id` and all that left the book with it, in the order of the file:
/// up to the highest one that is not `here`, and everything under that.
fn family(index: &Index, file: &mut File, id: &str, here: &dyn Fn(&str) -> bool) -> Result<Vec<Todo>> {
    let line = |id: &str| index.newest.get(id).and_then(|at| index.lines.get(at)).or_else(|| index.lines.values().find(|line| same_id(&line.id, id)));
    let Some(mut top) = line(id) else { return Ok(Vec::new()) };
    for _ in 0..MAX_CHAIN {
        match top.parent.as_deref().filter(|parent| !here(parent)).and_then(line) {
            Some(parent) => top = parent,
            None => break,
        }
    }
    let mut ids: BTreeSet<&str> = [top.id.as_str()].into();
    loop {
        let more: Vec<&str> = index.lines.values().filter(|l| l.parent.as_deref().is_some_and(|p| ids.contains(p)) && !ids.contains(l.id.as_str())).map(|l| l.id.as_str()).collect();
        if more.is_empty() {
            break;
        }
        ids.extend(more);
    }
    index.lines.values().filter(|l| ids.contains(l.id.as_str())).map(|line| read(file, line)).collect()
}

/// One todo whole, with those that left with it.
pub(crate) fn one(home: &Path, canvas: &str, id: &str) -> Result<Option<ClosedTodo>> {
    let family = with_index(home, canvas, |index, file| family(index, file, id, &|_| false))?.unwrap_or_default();
    let todo = family.iter().find(|t| same_id(&t.id, id)).cloned();
    Ok(todo.map(|todo| ClosedTodo { family: family.iter().filter(|t| t.id != todo.id).map(Todo::brief).collect(), todo }))
}

/// What comes back into `book` when `id` is opened again (nothing: it is
/// there, or it never left).
pub(super) fn to_open(home: &Path, canvas: &str, book: &TodoBook, id: &str) -> Result<Vec<Todo>> {
    if book.todo(id).is_some() {
        return Ok(Vec::new());
    }
    Ok(with_index(home, canvas, |index, file| family(index, file, id, &|id| book.todo(id).is_some()))?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use canvas_model::todos::{LogEntry, Status};

    use super::*;

    const CANVAS: &str = "c1";

    fn home() -> PathBuf {
        let home = std::env::temp_dir().join(format!("atelier-closed-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(todos_dir(&home, CANVAS)).unwrap();
        home
    }

    fn closed(n: usize, parent: Option<usize>) -> Todo {
        let id = |n: usize| format!("DEC-{n:03}");
        Todo { id: id(n), title: format!("Todo {n}"), status: Status::Done, parent: parent.map(id), body: format!("What was found in part {n}. ").repeat(30), log: vec![LogEntry { text: "Looked at it".into(), ..Default::default() }; 8], ..Default::default() }
    }

    fn append(home: &Path, text: &str) {
        let mut file = File::options().create(true).append(true).open(todos_dir(home, CANVAS).join(LEFT)).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn line(todo: &Todo) -> String {
        serde_json::to_string(todo).unwrap() + "\n"
    }

    fn ids(todos: &[Todo]) -> Vec<&str> {
        todos.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn the_newest_line_of_each_shows_and_a_cut_one_does_not() {
        let home = home();
        assert_eq!(page(&home, CANVAS, "", None).unwrap(), ClosedPage::default(), "no file: nothing left");
        assert_eq!(one(&home, CANVAS, "DEC-001").unwrap(), None);
        append(&home, &(line(&closed(1, None)) + &line(&closed(2, Some(1))) + "{\"id\":\"DEC-003\",\"ti\n"));
        assert_eq!(ids(&page(&home, CANVAS, "", None).unwrap().todos), ["DEC-002", "DEC-001"]);
        // More lines came, one of them only half.
        let newer = Todo { title: "Newer words".into(), ..closed(1, None) };
        append(&home, &(line(&newer) + &line(&closed(4, None))[..40]));
        let all = page(&home, CANVAS, "", None).unwrap();
        assert_eq!((ids(&all.todos), all.next), (vec!["DEC-001", "DEC-002"], None));
        assert_eq!((all.todos[0].title.as_str(), all.todos[0].body.as_str()), ("Newer words", ""), "in short");
        assert_eq!(ids(&page(&home, CANVAS, "NEWER", None).unwrap().todos), ["DEC-001"]);
        assert!(page(&home, CANVAS, "Todo 1", None).unwrap().todos.is_empty(), "not the words of its older line");
        assert_eq!(ids(&page(&home, CANVAS, "dec-001 found", None).unwrap().todos), ["DEC-001", "DEC-002"], "what is under it too");
        let whole = one(&home, CANVAS, "dec-2").unwrap().unwrap();
        assert_eq!((&whole.todo, ids(&whole.family)), (&closed(2, Some(1)), vec!["DEC-001"]));
        // Another file in its place.
        std::fs::write(todos_dir(&home, CANVAS).join(LEFT), line(&closed(7, None)) + &line(&closed(8, None)).repeat(9)).unwrap();
        assert_eq!(ids(&page(&home, CANVAS, "", None).unwrap().todos), ["DEC-008", "DEC-007"]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_family_is_all_that_left_together() {
        let home = home();
        // 1 > 2 > 3 and 1 > 4; 5 alone; 9 is a goal that stays in the book.
        let lines: String = [closed(3, Some(2)), closed(2, Some(1)), closed(1, Some(9)), closed(4, Some(1)), closed(5, Some(9))].iter().map(line).collect();
        append(&home, &lines);
        let mut book = TodoBook::default();
        assert_eq!(ids(&to_open(&home, CANVAS, &book, "DEC-003").unwrap()), ["DEC-003", "DEC-002", "DEC-001", "DEC-004"]);
        assert_eq!(ids(&to_open(&home, CANVAS, &book, "DEC-005").unwrap()), ["DEC-005"]);
        assert!(to_open(&home, CANVAS, &book, "DEC-077").unwrap().is_empty());
        book.todos.push(closed(1, Some(9)));
        assert!(to_open(&home, CANVAS, &book, "DEC-001").unwrap().is_empty(), "it is in the book");
        assert_eq!(ids(&to_open(&home, CANVAS, &book, "DEC-003").unwrap()), ["DEC-003", "DEC-002"], "only up to what is in the book");
        let _ = std::fs::remove_dir_all(home);
    }

    /// 20,000 todos, 20 MB: a page and one todo take a moment, also the first
    /// time, and no page reads the whole file.
    #[test]
    fn a_large_archive_is_read_a_page_at_a_time() {
        const ALL: usize = 20_000;
        let home = home();
        let text: String = (1..=ALL).map(|n| line(&closed(n, None))).collect();
        assert!(text.len() > 20_000_000, "{}", text.len());
        append(&home, &text);
        let mut times = Vec::new();
        let mut timed = |what: &'static str, limit_ms: u128, f: &mut dyn FnMut()| {
            let from = std::time::Instant::now();
            f();
            times.push((what, from.elapsed().as_millis(), limit_ms));
        };
        let mut next = None;
        timed("the first page, with a look at the whole file", 5_000, &mut || {
            let first = page(&home, CANVAS, "", None).unwrap();
            assert_eq!((first.todos.len(), first.todos[0].id.as_str()), (PAGE, "DEC-20000"));
            next = first.next;
        });
        timed("the next page", 300, &mut || assert_eq!(page(&home, CANVAS, "", next).unwrap().todos[0].id, "DEC-19950"));
        timed("one todo", 300, &mut || assert_eq!(one(&home, CANVAS, "DEC-001").unwrap().unwrap().todo, closed(1, None)));
        timed("a page without a result", 1_500, &mut || {
            let none = page(&home, CANVAS, "nothing has this", None).unwrap();
            assert!(none.todos.is_empty() && none.next.is_some(), "it says where to go on");
        });
        println!("{times:?}");
        // Every page once: all of them, none twice.
        let (mut seen, mut before, mut pages) = (BTreeSet::new(), None, 0);
        loop {
            let one = page(&home, CANVAS, "dec-1", before).unwrap();
            assert!(one.todos.iter().all(|t| seen.insert(t.id.clone())));
            (before, pages) = (one.next, pages + 1);
            if before.is_none() {
                break;
            }
        }
        assert_eq!(seen.len(), (1..=ALL).filter(|n| n.to_string().starts_with('1') && *n >= 100).count());
        assert!(pages > 5);
        assert!(times.iter().all(|(_, took, limit)| took < limit), "{times:?}");
        let _ = std::fs::remove_dir_all(home);
    }
}
