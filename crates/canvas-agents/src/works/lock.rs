//! One engine for one factory: two locks that the system gives back when the
//! engine's process ends, however it ends.
//!
//! `<home>/works/<key>/engine.lock` keeps out a second engine of this data
//! home. `<group folder>/.canvas/factory.lock` keeps out another instance with
//! the same folder. A lock does not travel with a synchronized folder, so a
//! record beside it says who runs the factory: a folder of another machine is
//! taken only when a person says so ([`Engine::take_over`]). The record is a
//! file of its own because nobody can read a locked file on Windows.

use std::fs::{File, TryLockError};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Who runs a factory.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Owner {
    /// Of this start of the engine: `KeeperState::owner`.
    pub id: String,
    /// `canvas_model::works::key`.
    pub key: String,
    /// The computer's name.
    pub machine: String,
    pub instance: String,
    /// The group folder with links resolved (filled in by [`Engine::take`]).
    pub path: String,
    pub started_ms: u64,
}

impl Owner {
    /// This process, for the factory `key`.
    pub fn new(key: &str, instance: &str) -> Owner {
        Owner { id: uuid::Uuid::new_v4().to_string(), key: key.into(), machine: canvas_sys::host::machine_name(), instance: instance.into(), path: String::new(), started_ms: super::now_ms() }
    }
}

/// Why an engine cannot run.
#[derive(Debug, PartialEq)]
pub enum Held {
    /// Another engine runs it now.
    Busy(Box<Owner>),
    /// No engine runs it here, but another machine used the same folder last:
    /// a person must say that it moves.
    OtherMachine(Box<Owner>),
    Io(String),
}

/// The right to run one factory, for as long as it lives.
#[derive(Debug)]
pub struct Engine {
    locks: [File; 2],
    pub owner: Owner,
}

impl Drop for Engine {
    fn drop(&mut self) {
        for lock in &self.locks {
            // Not left to the close: a process that another thread starts at
            // this moment has a copy of the descriptor until it runs (Unix).
            let _ = lock.unlock();
        }
    }
}

const RECORD: &str = "factory.owner.json";

impl Engine {
    pub fn take(home: &Path, folder: &Path, owner: &Owner) -> Result<Engine, Held> {
        Self::take_from(home, folder, owner, None)
    }

    /// [`Engine::take`] after a person said that the factory moves here from
    /// `from`; refused when somebody else has it by now.
    pub fn take_over(home: &Path, folder: &Path, owner: &Owner, from: &Owner) -> Result<Engine, Held> {
        Self::take_from(home, folder, owner, Some(from))
    }

    fn take_from(home: &Path, folder: &Path, owner: &Owner, from: Option<&Owner>) -> Result<Engine, Held> {
        let io = |what: &Path, e: std::io::Error| Held::Io(format!("{}: {e}", what.display()));
        // One folder has one name here, whatever link or case led to it.
        let folder = std::fs::canonicalize(folder).map_err(|e| io(folder, e))?;
        let owner = Owner { path: folder.to_string_lossy().into_owned(), ..owner.clone() };
        let own = super::dir(home, &owner.key);
        let shared = folder.join(".canvas");
        super::make_dir(&own).map_err(|e| io(&own, e))?;
        std::fs::create_dir_all(&shared).map_err(|e| io(&shared, e))?;
        let mine = hold(&own.join("engine.lock"), &own.join("engine.owner.json"))?;
        let record = shared.join(RECORD);
        let theirs = match hold(&shared.join("factory.lock"), &record) {
            Ok(lock) => lock,
            Err(held) => {
                let _ = mine.unlock();
                return Err(held);
            }
        };
        let engine = Engine { locks: [mine, theirs], owner };
        // Only a missing record means there is no previous owner to consult.
        match super::spawn::read::<Owner>(&record).map_err(|e| io(&record, e))? {
            Some(last) if last.machine != engine.owner.machine && last.path == engine.owner.path && from != Some(&last) => return Err(Held::OtherMachine(Box::new(last))),
            _ => {}
        }
        let text = serde_json::to_vec(&engine.owner).unwrap_or_default();
        for record in [own.join("engine.owner.json"), record] {
            canvas_sys::fs::write_private(&record, &text).map_err(|e| io(&record, e))?;
        }
        Ok(engine)
    }
}

fn who(record: &Path) -> Option<Owner> {
    serde_json::from_slice(&std::fs::read(record).ok()?).ok()
}

fn hold(path: &Path, record: &Path) -> Result<File, Held> {
    let failed = |e: std::io::Error| Held::Io(format!("{}: {e}", path.display()));
    let file = File::options().create(true).truncate(false).read(true).write(true).open(path).map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(Held::Busy(Box::new(who(record).unwrap_or_default()))),
        Err(TryLockError::Error(e)) => Err(failed(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use crate::works::testing::Temp;

    struct Factory {
        _temp: Temp,
        home: PathBuf,
        other_home: PathBuf,
        folder: PathBuf,
    }

    fn temp_factory() -> Factory {
        let temp = Temp::new("lock");
        let [home, other_home, folder] = ["home", "other", "Paint app"].map(|name| temp.join(name));
        for dir in [&home, &other_home, &folder] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Factory { _temp: temp, home, other_home, folder }
    }

    fn owner(id: &str) -> Owner {
        Owner { id: id.into(), key: "paint-app-1".into(), machine: "here".into(), instance: "test".into(), ..Owner::default() }
    }

    #[test]
    fn a_second_engine_is_refused() {
        let t = temp_factory();
        let first = Engine::take(&t.home, &t.folder, &owner("a")).unwrap();
        assert!(matches!(Engine::take(&t.home, &t.folder, &owner("b")), Err(Held::Busy(o)) if o.id == "a"));
        assert!(matches!(Engine::take(&t.other_home, &t.folder, &owner("c")), Err(Held::Busy(_))), "another instance, the same folder");
        drop(first);
        assert!(Engine::take(&t.home, &t.folder, &owner("b")).is_ok());
    }

    #[test]
    fn a_refused_engine_keeps_no_lock() {
        let t = temp_factory();
        let first = Engine::take(&t.home, &t.folder, &owner("a")).unwrap();
        assert!(Engine::take(&t.other_home, &t.folder, &owner("c")).is_err());
        drop(first);
        assert!(Engine::take(&t.other_home, &t.folder, &owner("c")).is_ok());
    }

    /// The record that another machine left in a synchronized folder.
    fn left_by(t: &Factory, machine: &str, path: &str) -> Owner {
        let there = Owner { machine: machine.into(), path: path.into(), ..owner("x") };
        std::fs::create_dir_all(t.folder.join(".canvas")).unwrap();
        std::fs::write(t.folder.join(".canvas").join(RECORD), serde_json::to_vec(&there).unwrap()).unwrap();
        there
    }

    fn canonical(folder: &Path) -> String {
        std::fs::canonicalize(folder).unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn a_folder_of_another_machine_asks_first() {
        let t = temp_factory();
        let there = left_by(&t, "laptop", &canonical(&t.folder));
        assert_eq!(Engine::take(&t.home, &t.folder, &owner("a")).unwrap_err(), Held::OtherMachine(Box::new(there.clone())));
        let stale = Owner { id: "y".into(), ..there.clone() };
        assert!(Engine::take_over(&t.home, &t.folder, &owner("a"), &stale).is_err(), "the person agreed to another state of things");
        drop(Engine::take_over(&t.home, &t.folder, &owner("a"), &there).unwrap());
        assert!(Engine::take(&t.home, &t.folder, &owner("b")).is_ok(), "it is this machine's now");
    }

    #[test]
    fn a_damaged_owner_record_is_not_permission_to_take_over() {
        let t = temp_factory();
        left_by(&t, "laptop", &canonical(&t.folder));
        let record = t.folder.join(".canvas").join(RECORD);
        std::fs::write(&record, "{").unwrap();
        assert!(matches!(Engine::take(&t.home, &t.folder, &owner("a")), Err(Held::Io(_))));
        assert_eq!(std::fs::read(&record).unwrap(), b"{");
        let there = left_by(&t, "laptop", &canonical(&t.folder));
        assert!(Engine::take_over(&t.home, &t.folder, &owner("a"), &there).is_ok());
    }

    #[test]
    fn a_copied_folder_is_not_another_machine() {
        let t = temp_factory();
        left_by(&t, "laptop", "/somewhere/else");
        assert!(Engine::take(&t.home, &t.folder, &owner("a")).is_ok());
    }

    #[test]
    fn the_same_folder_by_another_name_is_one_folder() {
        let t = temp_factory();
        let _first = Engine::take(&t.home, &t.folder, &owner("a")).unwrap();
        let mut names = vec![t.folder.join("..").join("Paint app")];
        if cfg!(windows) {
            names.push(t.folder.with_file_name("PAINT APP"));
        }
        #[cfg(unix)]
        {
            let link = t.folder.with_file_name("link");
            std::os::unix::fs::symlink(&t.folder, &link).unwrap();
            names.push(link);
        }
        for name in names {
            assert!(matches!(Engine::take(&t.other_home, &name, &owner("b")), Err(Held::Busy(o)) if o.id == "a" && o.path == canonical(&t.folder)), "{}", name.display());
        }
    }
}
