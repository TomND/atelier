//! The first ten minutes of a person with a factory, through the same [`Ui`]
//! as every step: an empty canvas, a group with a folder, an example copied
//! from the Factory page, read and approved, a request, and its result. No
//! file is edited by hand. The worker is the stand-in (`fake_part`).

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use super::{CANVAS, SIDEBAR, Ui, ctrl_digit, step};
use crate::client::conn::{self, ClientSession, ConnOptions, ConnTarget};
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

/// Types a line and then presses Enter, as a person does. The window takes
/// text that comes at once as pasted, and an Enter right behind it as a part of
/// it; so Enter comes after `end`, the end of the text, is on the screen.
fn enter<U: Ui>(ui: &mut U, text: &str, end: &str) -> Result<()> {
    ui.send(text.as_bytes())?;
    ui.wait(text, SECS, |t| t.contains(end))?;
    std::thread::sleep(Duration::from_millis(100));
    ui.send(b"\r")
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
    env.push(("ATELIER_FAKE_REQUEST_HOME", &home));
    let result = run(&own, &folder, &canvas, &words, &remote, &env, start);
    let stopped = super::stop_test_service(&own);
    result.and(stopped)
}

/// Leaves the window; the service goes on.
pub(super) fn leave<U: Ui>(instance: &Instance, mut ui: U) -> Result<()> {
    ui.send(&ctrl_digit(1))?;
    ui.send(b"q")?;
    std::thread::sleep(Duration::from_millis(300));
    if ui.text().contains("Detach (keep running)") {
        ui.send(b"\r")?;
    }
    let code = ui.wait_exit(Duration::from_secs(10))?;
    ensure!(code == 0, "client exited with {code}");
    ensure!(crate::client::conn::service_answers(instance), "the service goes on without a window");
    Ok(())
}

/// Pairs this device with the service, as `atelier remote pair` and
/// `atelier remote add` do; the words that open a window as this device.
fn pair(instance: &Instance) -> Result<[String; 2]> {
    use crate::client::rpc::Backend;
    let backend = crate::client::remote::RemoteBackend::new();
    let options = ConnOptions { name: "selftest".into(), rpc: Some(backend.clone()), ..Default::default() };
    let conn = conn::open(&ConnTarget::Local(instance.clone()), &options, &ClientSession::new())?;
    let backend: &dyn Backend = &*backend;
    let code = backend.pair_code(Some("first".into()))?.code;
    drop(conn);
    let port = conn::listening_port(instance).context("the service listens")?;
    let add = crate::remote_cli::AddArgs { name: "first".into(), addr: Some(format!("127.0.0.1:{port}")), code, ..Default::default() };
    crate::remote_cli::add(instance, add)?;
    Ok(["--remote".into(), "first".into()])
}

const EXAMPLES: [&str; 5] = ["not a factory yet", "Or start with an example", "Software", "Todo bot", "Notes digest"];
const LOOK_ONLY: &str = "You cannot approve, answer or release here.";

fn run<U: Ui>(instance: &Instance, folder: &Path, canvas: &Path, words: &[String], remote: &[String], env: &[(&str, &Path)], start: &impl Fn(&[String], &[(&str, &Path)]) -> Result<U>) -> Result<()> {
    let file = folder.join(".canvas").join("factory.yaml");
    let mut ui = start(&[words, remote].concat(), env)?;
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
    enter(&mut ui, "Helper", "Helper")?;
    ui.wait("the folder of the group", SECS, |t| t.contains("Folder for “Helper”"))?;
    enter(&mut ui, &folder.display().to_string(), &format!("work{}helper", std::path::MAIN_SEPARATOR))?;
    let end = Instant::now() + SECS;
    while !super::load(canvas).is_ok_and(|doc| doc.groups.iter().any(|g| g.name == "Helper" && g.folder.as_deref().is_some_and(|f| Path::new(f).ends_with("helper")))) {
        ensure!(Instant::now() < end, "the group has no folder\n{}", ui.text());
        std::thread::sleep(Duration::from_millis(200));
    }

    ui.send(&ctrl_digit(4))?;
    ui.wait("the three examples", SECS, |t| EXAMPLES.iter().all(|words| t.contains(words)))?;
    if !remote.is_empty() {
        step("the first factory over TCP: a window that the service does not know can only look, and says so; the same device does it all after it was paired");
        ui.wait("why this window cannot decide, and where to do it", SECS, |t| t.contains(LOOK_ONLY) && t.contains("atelier remote pair"))?;
        press(&mut ui, "Todo bot", CANVAS, "the refusal", |t| t.contains("Not in this window:"))?;
        ensure!(!ui.text().contains("Copy the example") && !file.exists(), "a refused press changes nothing\n{}", ui.text());
        leave(instance, ui)?;
        ui = start(&[words, &pair(instance)?].concat(), env)?;
        ui.wait("the canvas of the paired device", Duration::from_secs(40), |t| t.contains("SESSIONS") && t.contains("Helper"))?;
        ui.send(&ctrl_digit(4))?;
        ui.wait("the three examples, to press", SECS, |t| EXAMPLES.iter().all(|words| t.contains(words)) && !t.contains(LOOK_ONLY))?;
    }
    press(&mut ui, "Todo bot", CANVAS, "the question before the copy", |t| t.contains("Copy the example Todo bot?"))?;
    ensure!(!file.exists(), "nothing is copied before a yes");
    // Cancel is chosen: the other button is the yes.
    ui.send(b"\x1b[D")?;
    ui.send(b"\r")?;
    ui.wait("the file waits for the approval", SECS, |t| t.contains("approve"))?;
    ensure!(file.is_file(), "the example is in the folder");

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
    enter(&mut ui, "List the birthdays", "List the birthdays")?;
    ui.wait("the terminal agent filed the work", WORK, |t| t.contains("The request is "))?;
    press(&mut ui, "[Close]", (CANVAS.0, 170), "return to the full page", |t| !t.contains("Stop turn"))?;
    // The loop's proposal can stand there too. The request has one step, so the
    // person judges the request alone.
    let (x, y) = ui.locate("Needs you", SIDEBAR)?;
    ui.click(x + 1, y)?;
    ui.wait("the finished request", WORK, |t| t.contains("READY FOR YOU") && t.contains("List the birthdays"))?;
    ensure!(ui.text().contains("Imported 0") && ui.text().contains("Owner "), "the Factory page lacks its work source filters\n{}", ui.text());
    press(&mut ui, "List the birthdays", CANVAS, "the verdict", |t| t.contains("Good]") && t.contains("Not right]") && t.contains("Proof: file: results/") && t.contains("Open]"))?;
    press(&mut ui, "Good]", CANVAS, "the end of the review", |t| !t.contains("READY FOR YOU"))?;
    let results = folder.join("results");
    ensure!(std::fs::read_dir(&results).is_ok_and(|dir| dir.count() >= 1), "no result in {}", results.display());
    leave(instance, ui)
}
