//! The example factories (`examples/factories`), which are part of the
//! program: a person takes one on the page of a group, and the service copies
//! its files into the folder of the group.

/// An example: `files` are its paths (with `/`) and texts, the factory's own
/// file first.
#[derive(Clone, Copy, Debug)]
pub struct Example {
    /// Its folder in `examples/factories`.
    pub id: &'static str,
    pub name: &'static str,
    pub what: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

macro_rules! example {
    ($id:literal, $name:literal, $what:literal: $($path:literal),+ $(,)?) => {
        Example { id: $id, name: $name, what: $what, files: &[$(($path, include_str!(concat!("../../../../examples/factories/", $id, "/", $path)))),+] }
    };
}

pub const EXAMPLES: [Example; 3] = [
    example!("software", "Software", "It builds and reviews what you ask for in a git repository, and merges after your yes.":
        ".canvas/factory.yaml", ".canvas/RULES.md", ".canvas/prompts/plan.md", ".canvas/prompts/build.md", ".canvas/prompts/review.md", ".canvas/prompts/merge.md"),
    example!("todo-bot", "Todo bot", "It does one request after the other, also from the file requests.md.":
        ".canvas/factory.yaml", ".canvas/prompts/next.md", ".canvas/prompts/do.md", "requests.md"),
    example!("notes-digest", "Notes digest", "Each morning it reads the folder notes and writes one short report. It needs no git.":
        ".canvas/factory.yaml", ".canvas/prompts/digest.md", "notes/welcome.md"),
];

pub fn example(id: &str) -> Option<&'static Example> {
    EXAMPLES.iter().find(|example| example.id == id)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// No file of an example is forgotten here (its README is for the repository).
    #[test]
    fn all_files_are_in_the_program() {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/factories");
        for example in EXAMPLES {
            let root = examples.join(example.id);
            let (mut there, mut folders) = (Vec::new(), vec![root.clone()]);
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(folder).unwrap().flatten() {
                    if entry.path().is_dir() {
                        folders.push(entry.path());
                    } else {
                        there.push(entry.path().strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"));
                    }
                }
            }
            there.retain(|path| path != "README.md");
            there.sort();
            let mut known: Vec<&str> = example.files.iter().map(|(path, _)| *path).collect();
            assert_eq!(known[0], ".canvas/factory.yaml");
            known.sort_unstable();
            assert_eq!(known, there, "{}", example.id);
        }
    }
}
