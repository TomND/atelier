//! Factories in the service: their files, their workers, and what they say
//! to the page (types: `canvas_model::works`).
//!
//! A connected factory has its files in `<home>/works/<key>/`, never in the
//! group's folder (but for the lock there): `state.json` ([`store`]),
//! `engine.lock` ([`lock`]) and a folder for each run (`runs/<id>/`).

pub mod args;
pub mod helpers;
pub mod input;
pub mod lock;
pub mod runner;
pub mod secrets;
pub mod sources;
pub mod spawn;
pub mod store;
mod tree;

use std::io;
use std::path::{Path, PathBuf};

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
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or_default()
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
