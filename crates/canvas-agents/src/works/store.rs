//! Files that survive a crash at any point.
//!
//! A file is written whole beside the old one, flushed to the disk and then
//! renamed over it, so a reader never sees half of it. Its last field `sum`
//! is the SHA-256 of the rest, so a file that a disk or a sync program cut is
//! known. The version before stays as `<name>.prev`. A file of a newer
//! program, and one that cannot be read, is never overwritten.

use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

/// What [`load`] found.
#[derive(Debug, PartialEq)]
pub enum Loaded<T> {
    /// No file, and none before it.
    None,
    Good(T),
    /// The file is gone or broken; this is the one before it, and why.
    Previous(T, String),
    /// Nothing can be used, and nothing may be overwritten: why.
    Refused(String),
}

const SUM: &str = ",\"sum\":\"";
/// `,"sum":"` + 64 hex digits + `"}`.
const TAIL: usize = SUM.len() + 64 + 2;

fn sum(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// `value` as JSON with its sum. It must be an object with at least one
/// field, and no field of its own may be named `sum`.
fn sealed<T: Serialize>(value: &T) -> io::Result<String> {
    let text = serde_json::to_string(value)?;
    match text.strip_suffix('}') {
        Some(body) if text.starts_with("{\"") => Ok(format!("{body}{SUM}{}\"}}", sum(&text))),
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "only an object with fields can be stored")),
    }
}

/// The JSON in a sealed text, when the sum fits.
fn unsealed(text: &str) -> Option<String> {
    let at = text.len().checked_sub(TAIL)?;
    let (body, tail) = (text.get(..at)?, text.get(at..)?);
    let given = tail.strip_prefix(SUM)?.strip_suffix("\"}")?;
    let body = format!("{body}}}");
    (sum(&body) == given).then_some(body)
}

/// The version that a text names (0: none), also one with a wrong sum: a
/// newer program may seal in another way.
fn version(text: &str) -> u32 {
    #[derive(serde::Deserialize)]
    struct Versioned {
        #[serde(default)]
        version: u32,
    }
    serde_json::from_str::<Versioned>(text).map(|v| v.version).unwrap_or_default()
}

/// One file on the disk.
enum Found<T> {
    Missing,
    Good(T),
    Broken(String),
    /// Of a newer program, or it cannot be read now.
    Keep(String),
}

fn read<T: DeserializeOwned>(path: &Path, newest: u32) -> Found<T> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Found::Missing,
        Err(e) => return Found::Keep(format!("{} cannot be read: {e}", path.display())),
    };
    let text = String::from_utf8_lossy(&bytes);
    let version = version(&text);
    if version > newest {
        return Found::Keep(format!("{} is of a newer version of Atelier ({version}; this one knows {newest})", path.display()));
    }
    match unsealed(&text) {
        None => Found::Broken(format!("{} is not whole", path.display())),
        Some(body) => serde_json::from_str(&body).map_or_else(|e| Found::Broken(format!("{} cannot be understood: {e}", path.display())), Found::Good),
    }
}

/// Cleanup needs both copies, so a fallback would hide a missing one.
pub(super) fn exact<T: DeserializeOwned>(path: &Path, newest: u32) -> Option<T> {
    match read(path, newest) {
        Found::Good(value) => Some(value),
        _ => None,
    }
}

/// Where the version before of `path` is.
pub fn previous(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".prev");
    path.with_file_name(name)
}

/// Reads what [`save`] wrote. `newest` is the newest `version` that this
/// program knows.
pub fn load<T: DeserializeOwned>(path: &Path, newest: u32) -> Loaded<T> {
    let why = match read(path, newest) {
        Found::Good(value) => return Loaded::Good(value),
        Found::Keep(why) => return Loaded::Refused(why),
        Found::Broken(why) => Some(why),
        Found::Missing => None,
    };
    match (read(&previous(path), newest), why) {
        (Found::Good(value), why) => Loaded::Previous(value, why.unwrap_or_else(|| format!("{} is gone", path.display()))),
        (Found::Missing, None) => Loaded::None,
        (Found::Missing, Some(why)) => Loaded::Refused(format!("{why}, and there is none before it")),
        (Found::Broken(before) | Found::Keep(before), why) => Loaded::Refused(why.map_or(before.clone(), |why| format!("{why}; {before}"))),
    }
}

/// Writes `value` so that a crash at any point leaves it or the version
/// before, whole.
pub fn save<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    save_with(path, value, &canvas_sys::fs::write_private)
}

type Writer = dyn Fn(&Path, &[u8]) -> io::Result<()> + Send;

fn save_with<T: Serialize>(path: &Path, value: &T, write: &Writer) -> io::Result<()> {
    let text = sealed(value)?;
    let mine = version(&text);
    let refuse = |why: String| Err(io::Error::new(io::ErrorKind::InvalidData, why));
    // After a downgrade the backup can be the only copy from the newer program.
    let backup = previous(path);
    let before = read::<serde::de::IgnoredAny>(&backup, mine);
    if let Found::Keep(why) = before {
        return refuse(why);
    }
    // Only a whole file becomes the one before: a broken one must not take its place.
    match read::<serde::de::IgnoredAny>(path, mine) {
        Found::Good(_) => write(&backup, &std::fs::read(path)?)?,
        Found::Missing => {}
        Found::Keep(why) => return refuse(why),
        Found::Broken(why) => {
            if !matches!(before, Found::Good(_)) {
                return refuse(format!("{why}, and there is none before it"));
            }
        }
    }
    write(path, text.as_bytes())?;
    sync_dir(path);
    Ok(())
}

/// Makes a rename in the folder of `path` durable (Unix; NTFS journals it).
pub(crate) fn sync_dir(path: &Path) {
    if cfg!(unix)
        && let Some(dir) = path.parent()
        && let Ok(dir) = std::fs::File::open(dir)
    {
        let _ = dir.sync_all();
    }
}

/// A state that says who wrote it, and as which number.
pub trait Stamped {
    fn seq(&self) -> u64;
    fn owner(&self) -> &str;
}

#[derive(Debug, PartialEq, Eq)]
pub enum WriteError {
    /// Nothing changed on the disk; no action may start.
    Disk(String),
    /// Another engine wrote this file: this one must stop.
    Lost,
}

type Stamp = (u64, String);

/// The state file of one engine. It writes only over what it read or wrote
/// itself.
pub struct StateStore<T> {
    path: PathBuf,
    newest: u32,
    /// What must be on the disk (`None`: no file).
    known: Option<Stamp>,
    /// A write that failed, but may have reached the disk.
    tried: Option<Stamp>,
    writer: Box<Writer>,
    state: std::marker::PhantomData<fn(T)>,
}

impl<T: Stamped + Serialize + DeserializeOwned> StateStore<T> {
    /// Opens the file and gives what is in it. After [`Loaded::Refused`] each
    /// write fails too, because the file stays as it is.
    pub fn open(path: &Path, newest: u32) -> (Self, Loaded<T>) {
        let loaded = load::<T>(path, newest);
        // The stamp of the file itself, not of the one before.
        let known = match &loaded {
            Loaded::Good(state) => Some(stamp(state)),
            _ => None,
        };
        (StateStore { path: path.to_owned(), newest, known, tried: None, writer: Box::new(canvas_sys::fs::write_private), state: std::marker::PhantomData }, loaded)
    }

    /// Writes `state`. Only after `Ok` may its actions start.
    pub fn write(&mut self, state: &T) -> Result<(), WriteError> {
        match read::<T>(&self.path, self.newest) {
            Found::Good(there) => {
                let there = Some(stamp(&there));
                if there != self.known && there != self.tried {
                    return Err(WriteError::Lost);
                }
            }
            // Gone or cut: nobody else's work is lost.
            Found::Missing | Found::Broken(_) => {}
            Found::Keep(why) => return Err(WriteError::Disk(why)),
        }
        match save_with(&self.path, state, &*self.writer) {
            Ok(()) => {
                (self.known, self.tried) = (Some(stamp(state)), None);
                Ok(())
            }
            Err(e) => {
                self.tried = Some(stamp(state));
                Err(WriteError::Disk(format!("{}: {e}", self.path.display())))
            }
        }
    }
}

fn stamp<T: Stamped>(state: &T) -> Stamp {
    (state.seq(), state.owner().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;
    use serde::Deserialize;

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct TestState {
        version: u32,
        seq: u64,
        owner: String,
        text: String,
    }

    impl Stamped for TestState {
        fn seq(&self) -> u64 {
            self.seq
        }
        fn owner(&self) -> &str {
            &self.owner
        }
    }

    fn state(seq: u64) -> TestState {
        TestState { version: 1, seq, owner: "a".into(), text: "A step \"with\" }, ü and \n".into() }
    }

    fn temp() -> (Temp, PathBuf) {
        let dir = Temp::new("store");
        let path = dir.join("state.json");
        (dir, path)
    }

    #[test]
    fn what_is_saved_is_loaded() {
        let (dir, path) = temp();
        assert_eq!(load::<TestState>(&path, 1), Loaded::None);
        save(&path, &state(1)).unwrap();
        assert_eq!(load(&path, 1), Loaded::Good(state(1)));
        assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 1, "no temporary file stays");
        assert!(save(&path, &5).is_err() && save(&path, &serde_json::json!({})).is_err());
    }

    #[test]
    fn a_cut_state_file_falls_back_to_the_one_before() {
        let (dir, path) = temp();
        save(&path, &state(1)).unwrap();
        save(&path, &state(2)).unwrap();
        let whole = std::fs::read(&path).unwrap();
        for cut in [0, 1, whole.len() / 2, whole.len() - 1] {
            std::fs::write(&path, &whole[..cut]).unwrap();
            assert!(matches!(load::<TestState>(&path, 1), Loaded::Previous(s, _) if s.seq == 1), "cut at {cut}");
        }
        // The next save does not put the broken file in the place of the good one.
        save(&path, &state(3)).unwrap();
        assert_eq!(load(&path, 1), Loaded::Good(state(3)));
        assert_eq!(load(&previous(&path), 1), Loaded::Good(state(1)));
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(load::<TestState>(&path, 1), Loaded::Previous(s, _) if s.seq == 1), "gone");
        drop(dir);
    }

    #[test]
    fn a_changed_letter_is_seen() {
        let (_dir, path) = temp();
        save(&path, &state(1)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap().replace("\"seq\":1", "\"seq\":7");
        std::fs::write(&path, text).unwrap();
        assert!(matches!(load::<TestState>(&path, 1), Loaded::Refused(_)));
    }

    #[test]
    fn a_newer_store_is_refused_and_not_touched() {
        let (_dir, path) = temp();
        save(&path, &state(1)).unwrap();
        // The newer program seals in its own way.
        let newer = br#"{"version":2,"seq":9,"owner":"b","text":"","mark":"x"}"#;
        std::fs::write(&path, newer).unwrap();
        assert!(matches!(load::<TestState>(&path, 1), Loaded::Refused(why) if why.contains("newer")));
        assert!(save(&path, &state(2)).is_err());
        let (mut store, _) = StateStore::<TestState>::open(&path, 1);
        assert!(matches!(store.write(&state(2)), Err(WriteError::Disk(_))));
        assert_eq!(std::fs::read(&path).unwrap(), newer);
    }

    #[test]
    fn a_downgrade_cannot_replace_a_newer_backup_when_the_main_file_is_missing() {
        let (_dir, path) = temp();
        let newer = TestState { version: 2, ..state(9) };
        save(&previous(&path), &newer).unwrap();
        let (mut store, found) = StateStore::<TestState>::open(&path, 1);
        assert!(matches!(found, Loaded::Refused(_)));
        assert!(matches!(store.write(&state(1)), Err(WriteError::Disk(_))));
        assert!(!path.exists());
        assert_eq!(load(&previous(&path), 2), Loaded::Good(newer));
    }

    #[test]
    fn a_downgrade_cannot_rotate_over_a_newer_backup() {
        let (_dir, path) = temp();
        save(&path, &state(1)).unwrap();
        let newer = TestState { version: 2, ..state(9) };
        save(&previous(&path), &newer).unwrap();
        assert!(save(&path, &state(2)).is_err());
        assert_eq!(load(&path, 1), Loaded::Good(state(1)));
        assert_eq!(load(&previous(&path), 2), Loaded::Good(newer));
    }

    #[test]
    fn both_files_broken_is_refused() {
        let (_dir, path) = temp();
        save(&path, &state(1)).unwrap();
        save(&path, &state(2)).unwrap();
        std::fs::write(&path, "{").unwrap();
        std::fs::write(previous(&path), "").unwrap();
        assert!(matches!(load::<TestState>(&path, 1), Loaded::Refused(_)));
        assert!(save(&path, &state(3)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
    }

    #[test]
    fn a_store_that_someone_else_wrote_stops_this_engine() {
        let (_dir, path) = temp();
        let (mut store, found) = StateStore::<TestState>::open(&path, 1);
        assert_eq!(found, Loaded::None);
        store.write(&state(1)).unwrap();
        store.write(&state(2)).unwrap();
        for other in [TestState { owner: "b".into(), ..state(2) }, state(3)] {
            save(&path, &other).unwrap();
            assert_eq!(store.write(&state(4)), Err(WriteError::Lost));
            assert_eq!(load(&path, 1), Loaded::Good(other));
        }
        // The next engine goes on from what it read, whoever wrote it.
        let (mut next, _) = StateStore::<TestState>::open(&path, 1);
        next.write(&TestState { owner: "c".into(), ..state(4) }).unwrap();
        // A file that is gone is nobody's work.
        std::fs::remove_file(&path).unwrap();
        next.write(&TestState { owner: "c".into(), ..state(5) }).unwrap();
    }

    #[test]
    fn a_full_disk_starts_nothing() {
        let (_dir, path) = temp();
        let (mut store, _) = StateStore::<TestState>::open(&path, 1);
        store.write(&state(1)).unwrap();
        store.writer = Box::new(|_, _| Err(io::Error::from(io::ErrorKind::StorageFull)));
        assert!(matches!(store.write(&state(2)), Err(WriteError::Disk(_))));
        assert_eq!(load(&path, 1), Loaded::Good(state(1)));
        // The error came after the file was in its place: still ours.
        store.writer = Box::new(|path, bytes| canvas_sys::fs::write_private(path, bytes).and(if path.ends_with("state.json") { Err(io::Error::other("late")) } else { Ok(()) }));
        assert!(matches!(store.write(&state(2)), Err(WriteError::Disk(_))));
        store.writer = Box::new(canvas_sys::fs::write_private);
        store.write(&state(3)).unwrap();
        assert_eq!(load(&path, 1), Loaded::Good(state(3)));
    }
}
