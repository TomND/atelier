//! A factory of the month whose folder has no git, as many real ones: its
//! repository is in another folder tree (on GitHub's Windows computers on
//! another drive), and each step has a worktree of its own. A person approved
//! one time that it merges into `trunk` after the check `build`. The names have
//! spaces and letters that are not English.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use canvas_agents::prs_cli;
use canvas_agents::works::dir;
use serde_json::{Value, json};

use crate::factory_room::{DAY, EXE, Room, Time, Window};

pub const NAME: &str = "Grüne Werkstatt";
/// Requests of a day: each one is a pull request and a merge.
const EACH_DAY: usize = 5;

pub struct Yard {
    /// The folder tree of the repository.
    far: PathBuf,
    store: PathBuf,
    pulls: PathBuf,
}

impl Drop for Yard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.far);
    }
}

fn git(folder: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(folder).args(["-c", "user.name=Person", "-c", "user.email=person@example.com"]).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

impl Yard {
    pub fn new(room: &mut Room) -> Self {
        let far = Path::new(env!("CARGO_TARGET_TMPDIR")).join(uuid::Uuid::new_v4().simple().to_string());
        let (store, repository, pulls) = (far.join("store.git"), far.join("Repo für alles"), far.join("pulls"));
        let (folder, trees) = (room.root.join("Meine Gruppen").join(NAME), room.root.join("Meine Gruppen").join("Bäume der Schritte"));
        for dir in [&store, &repository, &pulls, &trees, &folder.join(".canvas").join("prompts")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        git(&store, &["init", "-q", "--bare", "-b", "trunk"]);
        git(&repository, &["init", "-q", "-b", "trunk"]);
        std::fs::write(repository.join("README.md"), "# Paint\n").unwrap();
        git(&repository, &["add", "-A"]);
        git(&repository, &["commit", "-q", "-m", "The first one"]);
        // The forge is known by its address alone: nothing goes over a network.
        git(&repository, &["remote", "add", "origin", "https://github.com/octo/paint.git"]);
        git(&repository, &["remote", "add", "store", &store.to_string_lossy()]);
        git(&repository, &["push", "-q", "store", "trunk"]);
        let yaml = format!(
            "name: Werkstatt\nagents:\n  builder: {{ program: claude, model: sonnet }}\nplanner: {{ agent: builder, prompt: .canvas/prompts/plan.md }}\nstages:\n  - {{ id: build, name: Build, agent: builder, limit: 2, prompt: .canvas/prompts/build.md }}\n  - {{ id: land, name: Land, agent: builder, limit: 1, prompt: .canvas/prompts/land.md }}\nroles: {{ merge: land }}\nfolders:\n  - '{}'\n  - '../Bäume der Schritte'\n",
            repository.display()
        );
        for (name, text) in [
            (".canvas/factory.yaml", yaml.as_str()),
            (".canvas/prompts/plan.md", "Each request is one step, and one of the kind `merge` that merges it into `trunk`.\n"),
            (".canvas/prompts/build.md", "Work in a worktree of your own, and open a pull request.\n\n{again}\n"),
            (".canvas/prompts/land.md", "Merge the pull request.\n\n{again}\n"),
            ("place.json", &json!({ "repository": repository, "trees": trees, "pulls": pulls, "branch": "trunk", "check": "build" }).to_string()),
        ] {
            std::fs::write(folder.join(name), text).unwrap();
        }
        assert!(!folder.ancestors().any(|dir| dir.join(".git").exists()), "the group's folder is in a repository");
        println!("the factory elsewhere: {} with the repository {}", folder.display(), repository.display());
        let gh = room.root.join("bin").join(format!("gh{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(EXE, &gh).unwrap();
        room.env = vec![("ATELIER_GH".into(), gh.display().to_string()), ("ATELIER_FAKE_PRS".into(), pulls.display().to_string())];
        room.add_at(NAME, folder);
        Yard { far, store, pulls }
    }

    /// The person approves the file, and the merges after their check.
    pub fn approve(&self, room: &Room, window: &mut Window, time: &Time) {
        window.approve(NAME);
        let action = json!({ "kind": "merge_after", "target": "trunk", "check": "build" });
        let said = prs_cli::ask_from(&room.instance.home, "works.standing", "", json!({ "factory": room.key(NAME), "proposal": action, "why": "Each merge is the same." })).unwrap().expect("an answer");
        assert!(said.ok, "{}", said.message);
        let id = said.message.trim_start_matches("Proposed as ").split('.').next().unwrap();
        window.yes(json!({ "op": "standing", "factory": room.key(NAME), "id": id, "act": { "do": "grant", "rev": 1, "until_ms": time.now() + 89 * DAY } }));
    }

    pub fn tell(&self, window: &mut Window, day: usize) {
        for n in 0..EACH_DAY {
            window.tell(NAME, &format!("Wände streichen, Tag {day}, Teil {n}"));
        }
    }

    /// The pull requests, as the forge has them.
    fn fixtures(&self) -> Vec<(PathBuf, Value)> {
        let files = std::fs::read_dir(&self.pulls).unwrap().flatten().map(|file| file.path()).filter(|path| path.extension().is_some_and(|end| end == "json"));
        files.filter_map(|path| Some((path.clone(), serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?))).collect()
    }

    /// The forge ends the checks that ran for some seconds.
    pub fn tick(&self) {
        for (path, mut pull) in self.fixtures() {
            let old = std::fs::metadata(&path).ok().and_then(|meta| meta.modified().ok()?.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(8));
            if old && pull["checks"][0]["conclusion"] == "PENDING" {
                assert_eq!(pull["state"], "OPEN", "merged before its check: {pull}");
                pull["checks"][0]["conclusion"] = "SUCCESS".into();
                let temp = path.with_extension("new");
                std::fs::write(&temp, pull.to_string()).unwrap();
                std::fs::rename(&temp, &path).unwrap();
            }
        }
    }

    pub fn is_done(&self, window: &Window) -> bool {
        window.page.factories.iter().find(|one| one.group == NAME).is_some_and(|one| one.runs.is_empty() && one.requests.is_empty() && one.ready.is_empty() && one.needs.is_empty() && one.waits.is_empty())
    }

    /// The titles on `trunk`, one for each merge, and the steps that used the approval.
    fn merges(&self, room: &Room) -> (Vec<String>, BTreeSet<String>) {
        let merged = git(&self.store, &["log", "--merges", "--format=%s", "trunk"]).lines().map(str::to_owned).collect();
        let log = std::fs::read_to_string(dir(&room.instance.home, &room.key(NAME)).join("standing.log")).unwrap_or_default();
        let used = log.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).filter(|line| line["outcome"] == true).map(|line| line["item"].as_str().unwrap().to_owned()).collect();
        (merged, used)
    }

    pub fn print(&self, room: &Room, waited: &BTreeSet<String>) -> String {
        let (merged, used) = self.merges(room);
        let pulls = self.fixtures();
        let text = format!("    elsewhere: {} pull requests, {} merges on trunk, {} on the approval, {} were a question before their check passed", pulls.len(), merged.len(), used.len(), waited.len());
        println!("{text}");
        text
    }

    /// At the end: each request is merged one time, and all of it on the approval.
    pub fn right(&self, room: &Room, days: usize, waited: &BTreeSet<String>) {
        self.print(room, waited);
        let (merged, used) = self.merges(room);
        assert_eq!((merged.len(), merged.iter().collect::<BTreeSet<_>>().len()), (days * EACH_DAY, days * EACH_DAY), "{merged:?}");
        assert_eq!(used.len(), days * EACH_DAY, "not each merge ran on the approval");
        assert!(self.fixtures().iter().all(|(_, pull)| pull["state"] == "MERGED"));
        // No kind of work was put into the folder of the group.
        assert!(!room.folder(NAME).join("results").exists());
    }
}
