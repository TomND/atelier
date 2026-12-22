//! A copy of the stores of a data home before another build of Atelier
//! writes in them: `<home>/backups/update-<date>-<ms>/`, with the folders of
//! the home, so that the way back is to copy its content over the home (docs/
//! DEVELOPMENT.md, *Back to an older version*). The first copy stays for
//! ever, and the newest [`KEEP`]; the copy of the move of the home
//! (`rename-…`, `home_move.rs`) stays too.
//!
//! Not in it: what no version writes over (reports, notes, uploads, the runs
//! of factories), programs, and the folders that hold secrets.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// How many copies stay beside the first.
const KEEP: usize = 5;
const UPDATE: &str = "update-";
const RENAME: &str = "rename-";
/// The build that made the last copy, and the `atelier` command it left.
const LAST: &str = "last-build";
/// In a copy: what it is. A folder without it is not deleted.
const ABOUT: &str = "COPY.json";

fn dir(home: &Path) -> PathBuf {
    home.join("backups")
}

/// `None`: it is not there. Everything else that cannot be read is an error.
fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("{} cannot be read", path.display())),
    }
}

/// The names in a folder, sorted; none when it is not there.
fn names(path: &Path) -> Result<Vec<String>> {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("{} cannot be read", path.display())),
    };
    let mut names = entries.map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned())).collect::<std::io::Result<Vec<_>>>().with_context(|| format!("{} cannot be read", path.display()))?;
    names.sort();
    Ok(names)
}

/// The stores of a home, relative to it.
fn stores(home: &Path) -> Result<Vec<PathBuf>> {
    let mut folders: Vec<PathBuf> = ["", "prefs", "bus", "reports", "automations"].map(PathBuf::from).into();
    for canvas in names(&home.join("canvas-agents"))? {
        folders.extend(["prs", "reviews", "todos"].map(|store| Path::new("canvas-agents").join(&canvas).join(store)));
    }
    let mut stores = Vec::new();
    for folder in folders {
        for name in names(&home.join(&folder))? {
            let ours = name.ends_with(".json") || name.ends_with(".yaml") || name.ends_with(".yml");
            // The book's own copies (service/todos/migrate.rs), and files of a running service.
            let skipped = name.starts_with("book.v") || name.starts_with("service-");
            if ours && !skipped && home.join(&folder).join(&name).is_file() {
                stores.push(folder.join(name));
            }
        }
    }
    Ok(stores)
}

/// What the last build that ran here left as the `atelier` command: also a
/// build that knows nothing of this module writes it (`cli::install_cli`).
fn state(home: &Path) -> Result<String> {
    let cli = read(&home.join("cli").join("atelier.build"))?.unwrap_or_default();
    Ok(format!("{}\n{}\n", crate::paths::build_id(), String::from_utf8_lossy(&cli).trim()))
}

/// Before the service writes anything: the copy, when another build ran here
/// last. `None`: none did, or there is nothing to copy.
pub fn before_first_write(home: &Path, now: u64) -> Result<Option<PathBuf>> {
    let last = read(&dir(home).join(LAST))?;
    if last.is_some_and(|last| state(home).is_ok_and(|state| last == state.as_bytes())) {
        return Ok(None);
    }
    let made = copy(home, UPDATE, now)?;
    prune(home);
    Ok(made)
}

/// After the copy and after the `atelier` command is in place. Not called
/// after a failed copy, so that the next start tries again.
pub fn remember(home: &Path) -> Result<()> {
    std::fs::create_dir_all(dir(home))?;
    Ok(std::fs::write(dir(home).join(LAST), state(home)?)?)
}

/// Before the home moves and the paths in its files are written again.
pub fn before_the_move(home: &Path, now: u64) -> Result<Option<PathBuf>> {
    copy(home, RENAME, now)
}

fn copy(home: &Path, kind: &str, now: u64) -> Result<Option<PathBuf>> {
    let stores = stores(home)?;
    if stores.is_empty() {
        return Ok(None);
    }
    let dir = dir(home);
    let (mut to, mut ms) = (dir.join(format!("{kind}{}-{now}", canvas_model::todos::date(now))), now);
    while to.symlink_metadata().is_ok() {
        ms += 1;
        to = dir.join(format!("{kind}{}-{ms}", canvas_model::todos::date(now)));
    }
    let temp = dir.join(format!(".{}.tmp", to.file_name().unwrap_or_default().to_string_lossy()));
    let made = fill(home, &stores, &temp, now).and_then(|()| std::fs::rename(&temp, &to).with_context(|| format!("{} cannot be made", to.display())));
    if made.is_err() {
        let _ = std::fs::remove_dir_all(&temp);
    }
    made.map(|()| Some(to))
}

/// Each file is read back and compared: a copy is whole, or there is none.
fn fill(home: &Path, stores: &[PathBuf], to: &Path, now: u64) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("{} cannot be made", to.display()))?;
    let mut files = Vec::new();
    for store in stores {
        // A window can end in this moment and take a file of its own with it.
        let Some(bytes) = read(&home.join(store))? else { continue };
        let target = to.join(store);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        write(&target, &bytes).with_context(|| format!("{} cannot be written", target.display()))?;
        anyhow::ensure!(read(&target)?.as_ref() == Some(&bytes), "{} does not read back as it was written", target.display());
        files.push(store.display().to_string());
    }
    let about = serde_json::json!({ "made_ms": now, "home": home.display().to_string(), "before": crate::paths::build_id(), "files": files });
    Ok(write(&to.join(ABOUT), &serde_json::to_vec_pretty(&about)?)?)
}

fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// The first copy and the newest stay.
fn prune(home: &Path) {
    let dir = dir(home);
    let Ok(all) = names(&dir) else { return };
    let mut copies: Vec<PathBuf> = all.iter().filter(|name| name.starts_with(UPDATE)).map(|name| dir.join(name)).filter(|copy| copy.join(ABOUT).is_file()).collect();
    copies.sort_by_key(|copy| copy.file_name().and_then(|name| name.to_str()?.rsplit('-').next()?.parse::<u64>().ok()));
    let newest = copies.len().saturating_sub(KEEP);
    for old in copies.iter().take(newest).skip(1) {
        let _ = std::fs::remove_dir_all(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;

    const BOOK: &str = "canvas-agents/c1/todos/book.json";

    fn put(home: &Path, file: &str, text: &str) {
        let path = home.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn copies(home: &Path) -> Vec<String> {
        names(&dir(home)).unwrap().into_iter().filter(|name| name != LAST).collect()
    }

    #[test]
    fn a_copy_is_made_when_another_build_ran_here_last() {
        let home = Temp::new("copy");
        assert_eq!(before_first_write(&home, 1_000).unwrap(), None, "a new home has nothing to copy");
        for (file, text) in [("canvas.json", "{}"), ("settings.json", "{\"client\":\"tui\"}"), (BOOK, "{\"version\":1}"), ("prefs/default-1.json", "{}"), ("reports/state.json", "{}")] {
            put(&home, file, text);
        }
        // Not stores, or secrets.
        for file in ["service-default.token", "remote/clients.json", "canvas-agents/c1/todos/book.v1.2026-01-01.json", "notebook/a.md", "reports/items/r1/meta.json"] {
            put(&home, file, "no");
        }
        let copy = before_first_write(&home, 2_000).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(copy.join(BOOK)).unwrap(), "{\"version\":1}");
        let about: serde_json::Value = serde_json::from_slice(&std::fs::read(copy.join(ABOUT)).unwrap()).unwrap();
        assert_eq!(about["files"].as_array().unwrap().len(), 5, "{about}");

        put(&home, "cli/atelier.build", crate::paths::build_id());
        remember(&home).unwrap();
        assert_eq!(before_first_write(&home, 3_000).unwrap(), None, "the same build again");
        // The older version ran here again.
        put(&home, "cli/atelier.build", "0.3.0-older");
        put(&home, BOOK, "{\"version\":1,\"boards\":[]}");
        let again = before_first_write(&home, 4_000).unwrap().unwrap();
        assert!(again != copy && std::fs::read_to_string(again.join(BOOK)).unwrap().contains("boards"));
        // Until it is remembered, each start tries again: a full disk can be better later.
        assert!(before_first_write(&home, 5_000).unwrap().is_some());
    }

    #[test]
    fn a_store_that_cannot_be_read_gives_no_copy() {
        let home = Temp::new("copy");
        put(&home, "canvas.json", "{}");
        put(&home, "backups", "a file where the folder must be");
        assert!(before_first_write(&home, 1_000).is_err());
        std::fs::remove_file(home.join("backups")).unwrap();
        put(&home, "backups/last-build/x", "a folder where the file must be");
        assert!(before_first_write(&home, 1_000).is_err(), "nobody can say which build ran last");
        assert_eq!(copies(&home), Vec::<String>::new());
    }

    #[test]
    fn the_first_copy_and_the_newest_stay() {
        let home = Temp::new("copy");
        put(&home, "canvas.json", "{}");
        put(&home, "backups/update-of-mine/note.txt", "a folder of the person");
        let moved = before_the_move(&home, 500).unwrap().unwrap();
        let all: Vec<PathBuf> = (1..=9).map(|n| before_first_write(&home, n * 100_000_000).unwrap().unwrap()).collect();
        let there: Vec<bool> = all.iter().map(|copy| copy.is_dir()).collect();
        assert_eq!(there, [true, false, false, false, true, true, true, true, true]);
        assert!(moved.is_dir() && home.join("backups/update-of-mine/note.txt").is_file());
        assert!(copies(&home).iter().all(|name| !name.starts_with('.')));
    }
}
