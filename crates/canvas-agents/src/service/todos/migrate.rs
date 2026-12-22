//! An old todo book becomes one of this version: first a copy of it on disk,
//! read back and compared, and only then the change. No copy, no change.

use std::path::{Path, PathBuf};

use canvas_model::todos::{self, TodoBook};

/// Copies `bytes` (the old book at `path`) next to it as
/// `book.v<version>.<date>.json`, then migrates `book`. The caller writes
/// the migrated book. `Err`: there is no copy, and `book` is as it was.
///
/// A copy with the same bytes counts as the copy (the old book was put back
/// by hand); one with other bytes is never written over.
pub(super) fn copy_and_migrate(path: &Path, bytes: &[u8], book: &mut TodoBook, now: u64) -> Result<PathBuf, String> {
    let why = |what: String| format!("the todo book is from an older atelier and must be copied before it is migrated, and {what}");
    let copy = copy(path, bytes, book.version, now).map_err(why)?;
    book.migrate(now);
    Ok(copy)
}

fn copy(path: &Path, bytes: &[u8], version: u32, now: u64) -> Result<PathBuf, String> {
    let dir = path.parent().ok_or("its folder is not known")?;
    let name = format!("book.v{version}.{}", todos::date(now));
    let same = |file: &Path| std::fs::read(file).is_ok_and(|old| old == bytes);
    let mine = |file: &Path| file.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("book.v{version}.")) && n.to_string_lossy().ends_with(".json"));
    if let Some(there) = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()).find(|f| mine(f) && same(f)) {
        return Ok(there);
    }
    let mut to = dir.join(format!("{name}.json"));
    let mut ms = now;
    while to.symlink_metadata().is_ok() {
        to = dir.join(format!("{name}.{ms}.json"));
        ms += 1;
    }
    super::write_durable(&to, bytes).map_err(|e| format!("the copy {} cannot be written: {e}", to.display()))?;
    if !same(&to) {
        return Err(format!("the copy {} does not read back as it was written", to.display()));
    }
    Ok(to)
}
