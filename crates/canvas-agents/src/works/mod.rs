//! Factories in the service: their files, their workers, and what they say
//! to the page (types: `canvas_model::works`).
//!
//! A connected factory has its files in `<home>/works/<key>/`, never in the
//! group's folder (but for the lock there): `state.json` ([`store`]),
//! `engine.lock` ([`lock`]) and a folder for each run (`runs/<id>/`).

pub mod args;
pub mod book;
mod calls;
pub(crate) mod chat;
pub mod changes;
pub mod cli;
pub mod commands;
pub mod engine;
pub mod fault;
pub mod feedback;
pub mod helpers;
pub mod host;
pub mod input;
#[allow(dead_code)] // The factory thread does not call it yet.
mod keepalive;
pub mod lock;
pub mod making;
mod last;
mod messages;
pub mod metrics;
pub mod outward;
pub(crate) mod owners;
pub mod passed;
pub mod person;
pub mod record;
mod repeat;
pub mod retention;
pub mod runner;
pub mod secrets;
pub mod small;
pub mod sources;
pub mod spawn;
pub mod stop;
pub mod store;
mod tree;
pub mod watch;
pub(crate) mod views;
pub mod world;
mod written;
pub(crate) mod wrote;

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use canvas_model::todos::FactoryStages;
use canvas_model::works::keeper::file;
use canvas_model::works::keeper::spec::May;
use serde::{Deserialize, Serialize};

/// Everything about factories in a data home.
pub fn root(home: &Path) -> PathBuf {
    home.join("works")
}

/// The files of the factory `key` (`canvas_model::works::key`).
pub fn dir(home: &Path, key: &str) -> PathBuf {
    root(home).join(key)
}

/// One connected factory.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Registration {
    /// `canvas_model::works::key` of the canvas and group.
    pub key: String,
    /// The group's folder.
    pub folder: String,
    pub canvas: String,
    pub group: String,
    pub name: String,
    pub connected_ms: u64,
}

/// `<home>/works/factories.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Factories {
    version: u32,
    factories: Vec<Registration>,
}

const FACTORIES_VERSION: u32 = 1;

/// The connected factories. An error is not "none".
pub fn connected(home: &Path) -> io::Result<Vec<Registration>> {
    match store::load::<Factories>(&root(home).join("factories.json"), FACTORIES_VERSION) {
        store::Loaded::None => Ok(Vec::new()),
        store::Loaded::Good(all) | store::Loaded::Previous(all, _) => Ok(all.factories),
        store::Loaded::Refused(why) => Err(io::Error::other(why)),
    }
}

fn named_file(home: &Path, reg: &Registration) -> Result<canvas_model::works::keeper::spec::EngineFile, String> {
    let read = |path: PathBuf| world::read_text(&path).and_then(|text| file::parse(&text).file.ok_or_else(|| "it has an error".to_owned()));
    if !reg.folder.is_empty() {
        read(Path::new(&reg.folder).join(".canvas").join(world::FILE)).or_else(|why| read(dir(home, &reg.key).join("good.yaml")).map_err(|_| why))
    } else {
        read(dir(home, &reg.key).join("good.yaml"))
    }
}

/// The stages for work of the factories of a canvas, as their files are now (a
/// file with an error: its last good version). What cannot be read says so.
pub fn stages(home: &Path, canvas: &str) -> Vec<FactoryStages> {
    let all = match connected(home) {
        Ok(all) => all,
        Err(e) => return vec![FactoryStages { unread: Some(format!("the list of the factories cannot be read: {e}")), ..FactoryStages::default() }],
    };
    let of = |reg: &Registration| {
        let known = FactoryStages { group: reg.group.clone(), name: reg.name.clone(), ..FactoryStages::default() };
        match named_file(home, reg) {
            Ok(file) => FactoryStages { name: file.base.name, stages: file.base.stages.iter().filter(|s| s.checks.is_none()).map(|s| s.id.clone()).collect(), roles: file.more.roles, ..known },
            Err(why) => FactoryStages { unread: Some(why), ..known },
        }
    };
    all.iter().filter(|reg| reg.canvas == canvas).map(of).collect()
}

/// What the approved file of a factory says about chats.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Chats {
    pub group: String,
    pub name: String,
    /// The board that the file names (empty: the first one of the group).
    pub board: String,
    /// Chat → the accounts there that are the person.
    pub owners: BTreeMap<String, Vec<String>>,
    /// Those of them whose messages are accepted at once.
    pub at_once: BTreeMap<String, Vec<String>>,
    /// Those that may say that the owner is here.
    pub live: BTreeMap<String, Vec<String>>,
    /// Nobody can say what the person approved.
    pub unread: bool,
}

/// The chats of the factories of a canvas, as their approved files say now. A
/// file that nobody approved says nothing, and what cannot be read accepts
/// nothing: such a message waits for a person.
pub(crate) fn chats(home: &Path, canvas: &str) -> Vec<Chats> {
    let of = |reg: &Registration| {
        let own = dir(home, &reg.key);
        let known = Chats { group: reg.group.clone(), name: reg.name.clone(), ..Chats::default() };
        let approval = match world::trust(&own).0.get() {
            Ok(approval) => approval?,
            Err(_) => return Some(Chats { unread: true, ..known }),
        };
        let read = |path: PathBuf| file::parse(&world::read_text(&path).ok()?).file;
        let live = read(Path::new(&reg.folder).join(".canvas").join(world::FILE)).or_else(|| read(own.join("good.yaml"))).unwrap_or_else(|| approval.file.clone());
        let file = canvas_model::works::keeper::trust::effective(&live, Some(&approval), &BTreeMap::new()).file;
        let live = file.more.may.iter().map(|(chat, ids)| (chat.clone(), ids.iter().filter(|(_, may)| may.contains(&May::Live)).map(|(id, _)| id.clone()).collect())).collect();
        Some(Chats { name: file.base.name, live, board: file.base.board.unwrap_or_default(), owners: file.more.owners, at_once: file.more.at_once, ..known })
    };
    match connected(home) {
        Ok(all) => all.iter().filter(|reg| reg.canvas == canvas).filter_map(of).collect(),
        Err(_) => vec![Chats { name: "the list of the factories".into(), unread: true, ..Chats::default() }],
    }
}

/// After how many days a quiet step of a board goes to the archive, as the
/// files of the factories of a canvas say it (`limits.archive_days`). One that
/// cannot be read keeps its steps (0).
pub(crate) fn archive_days(home: &Path, book: &canvas_model::todos::TodoBook, canvas: &str) -> Result<BTreeMap<String, u32>, String> {
    let mut days: BTreeMap<String, u32> = BTreeMap::new();
    for reg in connected(home).map_err(|e| e.to_string())?.iter().filter(|reg| reg.canvas == canvas) {
        let read = |path: PathBuf| file::parse(&world::read_text(&path).ok()?).file;
        let file = read(Path::new(&reg.folder).join(".canvas").join(world::FILE)).or_else(|| read(dir(home, &reg.key).join("good.yaml")));
        let own = file.map_or(0, |file| file.base.limits.archive_days);
        for board in book.group_board_ids(&reg.group) {
            // Of two factories on one board, the more careful one counts.
            days.entry(board).and_modify(|known| *known = if *known == 0 || own == 0 { 0 } else { own.max(*known) }).or_insert(own);
        }
    }
    Ok(days)
}

pub fn set_connected(home: &Path, factories: &[Registration]) -> io::Result<()> {
    make_dir(&root(home))?;
    store::save(&root(home).join("factories.json"), &Factories { version: FACTORIES_VERSION, factories: factories.to_vec() })
}

/// A file of this name stops all work of a data home (in [`root`]) or of one
/// factory (in [`dir`]).
pub const STOP: &str = "STOP";

/// Whether a file that stops something is there. One of which nobody can say
/// it counts as there.
pub(crate) fn is_there(path: &Path) -> bool {
    path.try_exists().unwrap_or(true)
}

/// Creates `dir` and its parents, for this user only (Windows: the data home
/// is in the user's profile, and each private file has its own protection).
pub(crate) fn make_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        canvas_sys::fs::private_dir(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Wall time in Unix milliseconds.
pub(crate) fn now_ms() -> u64 {
    canvas_common::clock::wall_ms()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_stop_file_that_nobody_can_see_is_a_stop() {
        use std::os::unix::fs::PermissionsExt;
        let temp = testing::Temp::new("stop-there");
        let dir = temp.join("closed");
        std::fs::create_dir(&dir).unwrap();
        assert!(!is_there(&dir.join(STOP)));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        // The user root can always look.
        let open = std::fs::read_dir(&dir).is_ok();
        let there = is_there(&dir.join(STOP));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(there || open);
    }
}

#[cfg(test)]
mod at_once_tests {
    use canvas_model::works::keeper::trust::Approval;

    use super::*;

    #[test]
    fn only_the_approved_file_accepts_at_once_and_what_cannot_be_read_accepts_nothing() {
        let temp = testing::Temp::new("at-once");
        let (home, folder) = (temp.join("home"), temp.join("paint-app"));
        std::fs::create_dir_all(folder.join(".canvas")).unwrap();
        let reg = Registration { key: "paint-app-1".into(), folder: folder.display().to_string(), canvas: "c1".into(), group: "g1".into(), name: "Paint app".into(), connected_ms: 1 };
        set_connected(&home, std::slice::from_ref(&reg)).unwrap();
        make_dir(&dir(&home, &reg.key)).unwrap();
        let path = folder.join(".canvas").join(world::FILE);
        let write = |owners: &str| std::fs::write(&path, format!("name: Paint app\n{owners}")).unwrap();
        let approve = || {
            let (file, hashes, _) = world::to_approve(&folder).unwrap();
            world::trust(&dir(&home, &reg.key)).0.change(None, |approval| *approval = Some(Approval::default().renew(&file, &hashes, "you", 1))).unwrap();
        };
        let ids = || chats(&home, "c1").into_iter().flat_map(|one| one.at_once.into_iter().map(move |(chat, ids)| format!("{} {chat} {}", one.group, ids.join(" ")))).collect::<Vec<_>>();
        write("owners: { chat: [{ id: \"1\", accept: at-once }] }\n");
        assert!(ids().is_empty(), "nobody approved it");
        approve();
        assert_eq!(ids(), ["g1 chat 1"]);
        assert!(chats(&home, "c2").is_empty(), "another canvas");
        write("owners: { chat: [{ id: \"1\", accept: at-once }, { id: \"2\", accept: at-once }] }\n");
        assert_eq!(ids(), ["g1 chat 1"], "the last approved version counts");
        // Also when the file of now cannot be used at all.
        std::fs::write(&path, "name: [").unwrap();
        assert_eq!(ids(), ["g1 chat 1"]);
        std::fs::write(dir(&home, &reg.key).join("trust.json"), "{").unwrap();
        assert!(ids().is_empty(), "an approval that cannot be read");
        std::fs::write(root(&home).join("factories.json"), "{").unwrap();
        assert!(ids().is_empty() && chats(&home, "c1").iter().all(|one| one.unread), "a list that cannot be read is not an empty one");
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::path::{Path, PathBuf};

    /// A folder of its own for one test, removed at its end.
    pub struct Temp(pub PathBuf);

    impl Temp {
        pub fn new(name: &str) -> Temp {
            let dir = std::env::temp_dir().join(format!("cc-works-{name}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
    }

    impl std::ops::Deref for Temp {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
