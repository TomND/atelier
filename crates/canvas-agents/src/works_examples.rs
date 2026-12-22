//! The example factories (`examples/factories`), which are part of the
//! program: a person takes one on the page, and it is copied into the folder
//! of the group. Nothing starts before the person approves the file.

use std::path::Path;

use canvas_model::works::examples::example;

/// Copies an example into `folder`. No file that is there is changed: with one
/// of the example's own files there already, nothing is copied.
pub fn copy(folder: &Path, name: &str) -> Result<String, String> {
    let files = example(name).ok_or_else(|| format!("there is no example {name:?}"))?.files;
    if !folder.is_dir() {
        return Err(format!("there is no folder {}", folder.display()));
    }
    if let Some((there, _)) = files.iter().find(|(path, _)| folder.join(path).symlink_metadata().is_ok()) {
        return Err(format!("{there} is in the folder already. Nothing was copied."));
    }
    // The factory's file is the last one: the page never sees a half copy.
    let mut made = Vec::new();
    for (path, text) in files.iter().rev() {
        let to = folder.join(path);
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(to.parent().unwrap_or(folder))?;
            std::io::Write::write_all(&mut std::fs::File::create_new(&to)?, text.as_bytes())
        };
        if let Err(e) = write() {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                let _ = std::fs::remove_file(&to);
            }
            made.iter().for_each(|file| drop(std::fs::remove_file(file)));
            return Err(format!("{path} cannot be written: {e}. Nothing was copied."));
        }
        made.push(to);
    }
    // Short: a long answer comes as a dialog over the page.
    Ok("The example is in the folder. Read what it may run, and approve it.".into())
}

#[cfg(test)]
mod tests {
    use canvas_model::works::examples::EXAMPLES;

    use super::*;

    #[test]
    fn each_copy_is_a_factory_and_nothing_is_written_over() {
        let root = std::env::temp_dir().join(format!("atelier-examples-{}", uuid::Uuid::new_v4()));
        for (name, files) in EXAMPLES.map(|one| (one.id, one.files)) {
            let folder = root.join(name);
            assert!(copy(&folder, name).unwrap_err().contains("no folder"));
            std::fs::create_dir_all(&folder).unwrap();
            // The last of its files is there.
            let (own, _) = files.last().unwrap();
            std::fs::create_dir_all(folder.join(own).parent().unwrap()).unwrap();
            std::fs::write(folder.join(own), "mine").unwrap();
            assert!(copy(&folder, name).unwrap_err().contains(own));
            assert_eq!(std::fs::read_to_string(folder.join(own)).unwrap(), "mine");
            assert!(!folder.join(".canvas/factory.yaml").exists());
            std::fs::remove_file(folder.join(own)).unwrap();
            copy(&folder, name).unwrap();
            let found = crate::works_check::check(&folder);
            assert!(found.is_empty(), "{name}: {found:?}");
            assert!(copy(&folder, name).is_err());
        }
        assert!(copy(&root, "../software").is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}
