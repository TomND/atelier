//! The work of a stage that has `commands` in place of an agent: they run one
//! after the other, the first that fails ends the run, and this program writes
//! the report. The runner starts it as `atelier factory commands`, like any
//! worker, so that limits, output, progress and a stop are the same.

use std::path::Path;
use std::process::{Command, Stdio};

use canvas_model::works::keeper::state::Role;
use serde_json::json;

use super::spawn;

/// The last characters of a command in the report.
const SHOWN: usize = 160;

/// `dir`: the folder of the run. Its `run.json` has the approved commands, and
/// nothing else says what runs.
pub fn run(dir: &Path) -> Result<(), String> {
    let spec = spawn::spec_of(dir).map_err(|e| format!("the folder of the run has no run.json: {e}"))?;
    if spec.commands.is_empty() {
        return Err("the run has no commands".into());
    }
    let own = spawn::read::<spawn::Claim>(&spawn::record_path(dir)).map_err(|e| e.to_string())?.ok_or("no runner for these commands")?;
    // The command interpreter is a separate process. Even two copies while
    // the same runner lives must not both enter the list.
    if !spawn::link_new(&dir.join("commands.claim"), &own).map_err(|e| e.to_string())? {
        return Err("the command list already started".into());
    }
    let mut failed = None;
    for (n, words) in spec.commands.iter().enumerate() {
        let shown = shown(words);
        println!("[{} of {}] {shown}", n + 1, spec.commands.len());
        let Some((program, args)) = words.split_first() else { return Err("a command is empty".into()) };
        // The folder, the variables and the output are those of this process.
        if !canvas_sys::process::is(own.pid, &own.identity) { return Err("the runner ended".into()); }
        super::last::launch(dir, &spec, &own)?;
        let why = match Command::new(program).args(args).stdin(Stdio::null()).status() {
            Ok(status) if status.success() => continue,
            Ok(status) => status.code().map_or_else(|| "was ended".to_owned(), |code| format!("ended with {code}")),
            Err(e) => format!("cannot start: {e}"),
        };
        failed = Some(format!("the command {} of {}, `{shown}`, {why}", n + 1, spec.commands.len()));
        break;
    }
    let report = report(spec.role, failed.as_deref(), &spec.commands);
    std::fs::write(dir.join(spawn::REPORT), report.to_string()).map_err(|e| format!("the report cannot be written: {e}"))
}

/// The name of the program and its arguments, without the folders above it.
fn shown(words: &[String]) -> String {
    let name = words.first().and_then(|program| Path::new(program).file_stem()).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    [name].into_iter().chain(words.iter().skip(1).cloned()).collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(SHOWN).collect()
}

fn report(role: Role, failed: Option<&str>, commands: &[Vec<String>]) -> serde_json::Value {
    let proof: Vec<_> = commands.iter().map(|words| json!({ "kind": "command", "target": shown(words) })).collect();
    match (failed, role) {
        // The work that it checks is not right; the check itself worked.
        (Some(why), Role::Checker) => json!({ "result": "done", "verdict": false, "line": why }),
        (Some(why), _) => json!({ "result": "failed", "line": why }),
        (None, Role::Checker) => json!({ "result": "done", "verdict": true, "line": format!("{} commands passed", commands.len()), "proof": proof }),
        (None, _) => json!({ "result": "done", "line": format!("{} commands ran to their end", commands.len()), "proof": proof }),
    }
}

#[cfg(test)]
mod tests {
    use canvas_model::works::keeper::talk::{self, Word};

    use super::super::spawn::RunSpec;
    use super::*;

    fn shell(line: &str) -> Vec<String> {
        let shell: &[&str] = if cfg!(windows) { &["cmd.exe", "/c"] } else { &["/bin/sh", "-c"] };
        shell.iter().map(|w| (*w).to_owned()).chain([line.to_owned()]).collect()
    }

    fn mark(path: &Path) -> Vec<String> {
        // Rust escapes quotes inside a Windows argument for a C runtime,
        // not for cmd /c. Use the same redirection as LINES below: otherwise
        // command one fails before it creates STOP (51693779435).
        if cfg!(windows) { shell(&format!("echo ran> {}", path.display())) } else { shell(&format!("echo ran > \"{}\"", path.display())) }
    }

    #[test]
    fn each_command_rechecks_the_stop_left_by_the_previous_one() {
        let temp = super::super::testing::Temp::new("commands-stop");
        let dir = temp.join("runs").join("r1");
        let commands = ["STOP", "second"].map(|name| mark(&dir.join(name))).to_vec();
        let spec = RunSpec { id: "r1".into(), commands, ..Default::default() };
        spawn::prepare(&dir, &spec, "").unwrap();
        let pid = std::process::id();
        let own = spawn::Claim { v: spawn::VERSION, pid, identity: canvas_sys::process::identity(pid).unwrap(), ..Default::default() };
        assert!(spawn::claim(&dir, &own).unwrap() && spawn::record(&dir, &own).unwrap());
        assert_eq!(run(&dir).unwrap_err(), "the factory stopped");
        assert!(dir.join("STOP").exists() && !dir.join("second").exists());
    }

    #[test]
    fn a_saved_command_list_without_a_live_claim_is_not_a_start_permission() {
        let temp = super::super::testing::Temp::new("commands-no-claim");
        let dir = temp.join("runs").join("r1");
        let marker = temp.join("started.txt");
        let commands = vec![mark(&marker)];
        let spec = RunSpec { id: "r1".into(), item: Some("A".into()), stage: "publish".into(), commands, ..RunSpec::default() };
        spawn::prepare(&dir, &spec, "").unwrap();
        let result = run(&dir);
        assert!(!marker.exists(), "ran the command without its runner: {result:?}");
        assert!(result.is_err());
    }

    /// The report of a run with these commands, and the files that they left.
    fn ran(name: &str, role: Role, lines: &[&str]) -> (talk::Report, Vec<String>) {
        let temp = super::super::testing::Temp::new(name);
        let dir = temp.0.join("runs").join("r1");
        std::fs::create_dir_all(&dir).unwrap();
        let commands = lines.iter().map(|line| shell(&line.replace("{run}", &dir.to_string_lossy()))).collect();
        // A command stage (maker or checker) always belongs to a saved step.
        use canvas_model::works::keeper::state::{KeeperState, RunRec, STATE_VERSION};
        let spec = RunSpec { v: 1, id: "r1".into(), role, commands, item: Some("A".into()), stage: "build".into(), ..RunSpec::default() };
        let mut state = KeeperState { version: STATE_VERSION, ..Default::default() };
        state.items.entry("A".into()).or_default().stage = spec.stage.clone();
        state.runs.insert(spec.id.clone(), RunRec { role, stage: spec.stage.clone(), item: spec.item.clone(), ..Default::default() });
        crate::works::store::save(&temp.join("state.json"), &state).unwrap();
        std::fs::write(dir.join(spawn::RUN), serde_json::to_vec(&spec).unwrap()).unwrap();
        // This unit test supplies the runner that normally owns the list.
        let pid = std::process::id();
        let own = spawn::Claim { v: spawn::VERSION, pid, identity: canvas_sys::process::identity(pid).unwrap(), ..Default::default() };
        assert!(spawn::claim(&dir, &own).unwrap() && spawn::record(&dir, &own).unwrap());
        run(&dir).unwrap();
        assert!(run(&dir).is_err(), "the same live claim cannot run the list twice");
        let text = std::fs::read_to_string(dir.join(spawn::REPORT)).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".txt")).collect();
        left.sort();
        (talk::report(role, Some(&text)).unwrap(), left)
    }

    const LINES: [&str; 3] = ["echo a> {run}/1.txt", "exit 3", "echo c> {run}/3.txt"];

    #[test]
    fn commands_run_in_order_and_stop_at_the_first_failure() {
        let (report, left) = ran("commands-fail", Role::Maker, &LINES);
        assert_eq!((report.result, left), (Word::Failed, vec!["1.txt".to_owned()]));
        assert!(report.line.contains("the command 2 of 3") && report.line.contains("exit 3") && report.line.contains("ended with 3"), "{}", report.line);
        let (report, left) = ran("commands-good", Role::Maker, &[LINES[0], LINES[2]]);
        assert_eq!((report.result, left.len(), report.proof.len()), (Word::Done, 2, 2));
    }

    #[test]
    fn its_report_is_made_by_the_runner() {
        // Whatever a command writes there: only the programs' ends count.
        let own = "echo {\"result\":\"done\",\"verdict\":true,\"line\":\"mine\"}> {run}/report.json";
        let (report, _) = ran("commands-own", Role::Checker, &[own, "exit 1"]);
        assert_eq!((report.result, report.verdict), (Word::Done, Some(false)));
        assert!(!report.line.contains("mine"), "{}", report.line);
        let (report, _) = ran("commands-own-good", Role::Maker, &[own]);
        assert_eq!(report.line, "1 commands ran to their end");
    }

    #[test]
    fn a_check_with_commands_says_that_the_work_is_not_right() {
        let (report, _) = ran("commands-check", Role::Checker, &LINES);
        assert_eq!((report.result, report.verdict), (Word::Done, Some(false)));
        let (report, _) = ran("commands-checked", Role::Checker, &LINES[..1]);
        assert_eq!((report.result, report.verdict), (Word::Done, Some(true)));
    }

    #[test]
    fn a_program_that_is_not_there_is_named() {
        let line = report(Role::Maker, Some("the command 1 of 1, `x`, cannot start: no"), &[vec!["x".into()]]);
        assert_eq!(line["result"], "failed");
        assert_eq!(shown(&["/a/b/tool.exe".into(), "--all\n".into()]), "tool --all");
    }
}
