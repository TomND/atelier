//! The first ten minutes of a person with a factory, through the same [`Ui`]
//! as every step: an empty canvas, a group with a folder, an example copied
//! from the Factory page, read and approved, a request, and its result. No
//! file is edited by hand. The worker is the stand-in (`fake_part`).

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use super::{CANVAS, SIDEBAR, Ui, ctrl_digit, step};
use crate::paths::Instance;

const SECS: Duration = Duration::from_secs(20);
/// A plan, a run and the page after it.
const WORK: Duration = Duration::from_secs(90);

/// Presses what is written there. The page does not count a press right after
/// it moved, so the press comes again until `then` is on the screen.
fn press<U: Ui>(ui: &mut U, label: &str, range: (u16, u16), then: &str, done: impl Fn(&str) -> bool) -> Result<()> {
    ui.wait(label, SECS, |t| t.contains(label))?;
    let end = Instant::now() + SECS;
    loop {
        std::thread::sleep(Duration::from_millis(900));
        if done(&ui.text()) {
            return Ok(());
        }
        ensure!(Instant::now() < end, "{then} did not come after {label:?}\n--- screen ---\n{}", ui.text());
        if let Some((x, y)) = ui.find_in(label, range.0, range.1) {
            ui.click(x + 2, y)?;
        }
    }
}

pub(super) fn first_factory_steps<U: Ui>(instance: &Instance, work: &Path, args: &[String], env: &[(&str, &Path)], start: &impl Fn(&[String], &[(&str, &Path)]) -> Result<U>) -> Result<()> {
    step("the first factory: an empty canvas, a new group with a folder; the Factory space says what a factory is and offers three examples; one is copied, read, approved, gets a request and shows its result; no file is edited by hand");
    let home = instance.home.join("first-factory");
    let (folder, log) = (work.join("helper"), home.join("log"));
    for dir in [&folder, &log] {
        std::fs::create_dir_all(dir)?;
    }
    let own = Instance::new(Some(format!("first{}", std::process::id())), Some(home.clone()), Some(instance.sessions_dir.clone()))?;
    let canvas = home.join("canvas.json");
    std::fs::write(&canvas, serde_json::to_string_pretty(&crate::client::doc::Doc::default())?)?;
    let text = |path: &Path| path.display().to_string();
    let words: Vec<String> = ["--instance", &own.name, "--home", &text(&home), "--sessions-dir", &text(&own.sessions_dir), "--cwd", &text(&folder), "--canvas", &text(&canvas)].iter().map(|word| (*word).to_owned()).collect();
    let remote = args.iter().position(|word| word == "--remote").map(|at| args[at..].iter().take(2).cloned().collect::<Vec<_>>()).unwrap_or_default();
    let worker = serde_json::json!({ "play": text(&log) }).to_string();
    // An agent home without automations: they would be a group already.
    let empty = home.join("agent-home");
    std::fs::create_dir_all(&empty)?;
    let mut env: Vec<(&str, &Path)> = env.iter().copied().filter(|(name, _)| *name != "COPILOT_HOME").collect();
    env.push(("COPILOT_HOME", &empty));
    env.push((crate::fake_worker::ENV, Path::new(&worker)));
    let result = run(&own, &folder, &canvas, &[words, remote].concat(), &env, start);
    let stopped = super::stop_test_service(&own);
    result.and(stopped)
}

fn run<U: Ui>(instance: &Instance, folder: &Path, canvas: &Path, args: &[String], env: &[(&str, &Path)], start: &impl Fn(&[String], &[(&str, &Path)]) -> Result<U>) -> Result<()> {
    let mut ui = start(args, env)?;
    ui.wait("the empty canvas", Duration::from_secs(40), |t| t.contains("Atelier") && t.contains("SESSIONS"))?;
    ui.send(&ctrl_digit(4))?;
    ui.wait("what a factory is, with no group", SECS, |t| t.contains("No factory yet.") && t.contains("A factory is a group whose agents work without you."))?;

    // A group with a folder, from the menu of the empty canvas.
    ui.send(&ctrl_digit(1))?;
    ui.wait("the canvas", SECS, |t| t.contains("SESSIONS"))?;
    let (x, y) = ((CANVAS.0 + CANVAS.1) / 2, 20);
    ui.send(format!("\x1b[<2;{};{}M", x + 1, y + 1).as_bytes())?;
    ui.send(format!("\x1b[<2;{};{}m", x + 1, y + 1).as_bytes())?;
    ui.wait("the canvas's menu", SECS, |t| t.contains("New group here"))?;
    let (x, y) = ui.find("New group here").context("New group here")?;
    ui.click(x + 2, y)?;
    ui.wait("the name of the group", SECS, |t| t.contains("New group"))?;
    ui.send(b"\x15")?;
    ui.send(b"Helper\r")?;
    ui.wait("the folder of the group", SECS, |t| t.contains("Folder for “Helper”"))?;
    ui.send(folder.display().to_string().as_bytes())?;
    ui.send(b"\r")?;
    let end = Instant::now() + SECS;
    while !super::load(canvas).is_ok_and(|doc| doc.groups.iter().any(|g| g.name == "Helper" && g.folder.as_deref().is_some_and(|f| Path::new(f).ends_with("helper")))) {
        ensure!(Instant::now() < end, "the group has no folder\n{}", ui.text());
        std::thread::sleep(Duration::from_millis(200));
    }

    ui.send(&ctrl_digit(4))?;
    ui.wait("the three examples", SECS, |t| ["not a factory yet", "Or start with an example", "Software", "Todo bot", "Notes digest"].iter().all(|words| t.contains(words)))?;
    press(&mut ui, "Todo bot", CANVAS, "the question before the copy", |t| t.contains("Copy the example Todo bot?"))?;
    ensure!(!folder.join(".canvas").join("factory.yaml").exists(), "nothing is copied before a yes");
    // Cancel is chosen: the other button is the yes.
    ui.send(b"\x1b[D")?;
    ui.send(b"\r")?;
    ui.wait("the file waits for the approval", SECS, |t| t.contains("approve"))?;
    ensure!(folder.join(".canvas").join("factory.yaml").is_file(), "the example is in the folder");

    press(&mut ui, "Make it a factory", CANVAS, "the approval", |t| t.contains("Connect Helper?"))?;
    ui.wait("what it may run", SECS, |t| t.contains("After your approval") && t.contains("claude"))?;
    // To the end of the list, then Approve.
    for _ in 0..4 {
        ui.send(b"\x1b[6~")?;
    }
    ui.wait("the end of the list", SECS, |t| t.contains("End of the list."))?;
    ui.send(b"\x1b[D")?;
    ui.send(b"\r")?;
    ui.wait("the factory", WORK, |t| t.contains("Todo bot") && t.contains("factory.yaml") && !t.contains("not a factory yet"))?;

    ui.send(b"/")?;
    ui.send(b"List the birthdays")?;
    ui.wait("the request in the line", SECS, |t| t.contains("List the birthdays"))?;
    ui.send(b"\r")?;
    // The loop's proposal can stand there too. The request has one step, so the
    // person judges the request alone.
    let (x, y) = ui.locate("Needs you", SIDEBAR)?;
    ui.click(x + 1, y)?;
    ui.wait("the finished request", WORK, |t| t.contains("READY FOR YOU") && t.contains("List the birthdays"))?;
    press(&mut ui, "List the birthdays", CANVAS, "the verdict", |t| t.contains("Good]") && t.contains("Not right]") && t.contains("Proof: file: results/") && t.contains("Open]"))?;
    press(&mut ui, "Good]", CANVAS, "the end of the review", |t| !t.contains("READY FOR YOU"))?;
    let results = folder.join("results");
    ensure!(std::fs::read_dir(&results).is_ok_and(|dir| dir.count() >= 1), "no result in {}", results.display());

    ui.send(&ctrl_digit(1))?;
    ui.send(b"q")?;
    std::thread::sleep(Duration::from_millis(300));
    if ui.text().contains("Detach (keep running)") {
        ui.send(b"\r")?;
    }
    let code = ui.wait_exit(Duration::from_secs(10))?;
    ensure!(code == 0, "client exited with {code}");
    ensure!(crate::client::conn::service_answers(instance), "the factory goes on without a window");
    Ok(())
}
