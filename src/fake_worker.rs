//! The stand-in agent (`fake_copilot`) as a worker of a factory: with
//! `ATELIER_FAKE_WORKER=<json>` a headless run does what the JSON says
//! ([`Worker`]) instead of a passive run. Nothing is sent anywhere.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use canvas_agents::works::{helpers, spawn};
use canvas_sys::spawn::{BREAKAWAY, CommandExt, DETACHED, NO_WINDOW};

pub const ENV: &str = "ATELIER_FAKE_WORKER";
/// The name of a copy that stands for a program which clean-ups leave alone.
pub const DAEMON: &str = "paintd";

/// What to do, in this order. Every process ends by itself after its `sleep_ms`.
#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Worker {
    /// Adds a line with the own pid to this file: a test counts real starts.
    append: Option<String>,
    /// Starts another one below this one, which keeps the output open.
    child: Option<serde_json::Value>,
    /// The program of `child` and `helper` (default: this one).
    child_program: Option<String>,
    /// Starts one in a session of its own, and names it as a helper of the run.
    helper: Option<serde_json::Value>,
    /// Starts one as the service is started (in no job of the run where the
    /// system allows it), and names it to nobody.
    apart: Option<serde_json::Value>,
    print: Option<String>,
    /// A test can hold the turn after its first output until the client has
    /// observed it. A failed test must not leave the stand-in running.
    wait_for: Option<std::path::PathBuf>,
    /// Says, as claude does, that its limit ends so many seconds from now.
    limit_in_s: Option<u64>,
    /// Prints this many bytes in lines.
    print_bytes: usize,
    /// Prints the own arguments, one on each line.
    print_args: bool,
    /// Prints the value of a variable (`NAME=value`, or `NAME` when it is not set).
    print_env: Vec<String>,
    /// Prints what comes by standard input.
    print_stdin: bool,
    /// Does this in a window of a service, as any program of this user can.
    press: Option<Press>,
    spin_ms: u64,
    sleep_ms: u64,
    /// Then works a twentieth of each second: a test beside it keeps its processor.
    pulse_s: u64,
    /// Then uses 20 ms of processor time each 5 seconds, as a program that hangs.
    trickle_s: u64,
    /// Then writes a line in the history of its conversation each second, as
    /// claude does, and nothing else.
    history_s: u64,
    /// Written to `report.json` of the run folder: an object, or a text as it is.
    report: Option<serde_json::Value>,
    /// The report of the first, second, … start as `append` counts them; the
    /// last one is for all the others too.
    reports: Vec<serde_json::Value>,
    /// Another one for each agent: the first own argument that has one here.
    of: std::collections::BTreeMap<String, serde_json::Value>,
    /// A text, and the report when the prompt (`prompt.md` of the run) has it:
    /// each one time, before the others. So a test sees what arrived.
    said: Vec<(String, serde_json::Value)>,
    /// Reports "done" with the value of this variable in its line.
    report_env: Option<String>,
    /// Plays its part in any factory, and logs its start in this folder ([`crate::fake_part`]).
    play: Option<std::path::PathBuf>,
    exit: i32,
}

#[derive(serde::Deserialize)]
struct Press {
    instance: String,
    home: std::path::PathBuf,
    sessions: std::path::PathBuf,
    /// With its `request`.
    line: serde_json::Value,
    /// The answer goes to this file.
    to: std::path::PathBuf,
}

impl Press {
    fn run(&self) -> Result<()> {
        use canvas_common::protocol::{CAP_WORKS, ClientMsg, ServiceMsg};
        use canvas_core::conn::{ClientSession, ConnOptions, ConnTarget, open};
        let instance = canvas_common::paths::Instance::new(Some(self.instance.clone()), Some(self.home.clone()), Some(self.sessions.clone()))?;
        let conn = open(&ConnTarget::Local(instance), &ConnOptions { caps: CAP_WORKS, ..ConnOptions::default() }, &ClientSession::new())?;
        conn.tx.send(ClientMsg::Bus { json: self.line.to_string() })?;
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            let Ok(ServiceMsg::Works { json }) = conn.rx.recv_timeout(Duration::from_millis(100)) else { continue };
            let said: serde_json::Value = serde_json::from_str(&json)?;
            if said.to_string().contains(self.line["request"].as_str().context("a request")?) {
                let part = self.to.with_extension("part");
                std::fs::write(&part, said.to_string())?;
                return Ok(std::fs::rename(part, &self.to)?);
            }
        }
        anyhow::bail!("no answer")
    }
}

pub fn run(text: &str, args: &[String]) -> Result<()> {
    let mut worker: Worker = serde_json::from_str(text)?;
    if let Some(own) = args.iter().find_map(|arg| worker.of.remove(arg)) {
        worker = serde_json::from_value(own)?;
    }
    if let Some(file) = &worker.append {
        std::fs::File::options().create(true).append(true).open(file)?.write_all(format!("{}\n", std::process::id()).as_bytes())?;
    }
    let program = worker.child_program.as_ref().map(std::path::PathBuf::from).map_or_else(std::env::current_exe, Ok)?;
    let below = |what: &serde_json::Value| {
        let mut command = Command::new(&program);
        command.args(["-p", "below"]).env(ENV, what.to_string()).stdin(Stdio::null());
        command
    };
    if let Some(child) = &worker.child {
        below(child).spawn()?;
    }
    let apart = |what: &serde_json::Value| {
        let mut command = below(what);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        // A job that lets nothing go keeps it below the run, which is right too.
        command.spawn_flags(DETACHED | NO_WINDOW | BREAKAWAY).spawn().or_else(|_| command.spawn_flags(DETACHED | NO_WINDOW).spawn())
    };
    if let Some(helper) = &worker.helper {
        helpers::add(&run_dir()?, apart(helper)?.id()).map_err(anyhow::Error::msg)?;
    }
    if let Some(other) = &worker.apart {
        apart(other)?;
    }
    if let Some(press) = &worker.press {
        press.run()?;
    }
    let mut out = std::io::stdout();
    if let Some(seconds) = worker.limit_in_s {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        println!("Claude AI usage limit reached|{}", now + seconds);
    }
    if let Some(text) = &worker.print {
        writeln!(out, "{text}")?;
    }
    let line = format!("{}\n", "0123456789".repeat(10));
    for _ in 0..worker.print_bytes.div_ceil(line.len()) {
        out.write_all(line.as_bytes())?;
    }
    if worker.print_args {
        args.iter().try_for_each(|arg| writeln!(out, "{arg}"))?;
    }
    for name in &worker.print_env {
        match std::env::var(name) {
            Ok(value) => writeln!(out, "{name}={value}")?,
            Err(_) => writeln!(out, "{name}")?,
        }
    }
    if !worker.said.is_empty() {
        let prompt = std::fs::read_to_string(run_dir()?.join("prompt.md"))?;
        for (n, (text, report)) in worker.said.iter().enumerate() {
            let mark = format!("{}.said{n}", worker.append.as_deref().context("`said` needs `append`")?);
            if prompt.contains(text.as_str()) && std::fs::File::create_new(mark).is_ok() {
                std::fs::write(run_dir()?.join("report.json"), report.to_string())?;
                return Ok(());
            }
        }
    }
    if worker.print_stdin {
        std::io::copy(&mut std::io::stdin(), &mut out)?;
    }
    out.flush()?;
    if let Some(path) = &worker.wait_for {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !path.is_file() {
            anyhow::ensure!(Instant::now() < deadline, "the client did not release the stand-in");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let end = Instant::now() + Duration::from_millis(worker.spin_ms);
    while Instant::now() < end {
        std::hint::black_box((0..10_000u64).fold(0, u64::wrapping_add));
    }
    std::thread::sleep(Duration::from_millis(worker.sleep_ms));
    let pulse = |ms: u64, every_ms: u64| {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            std::hint::black_box((0..10_000u64).fold(0, u64::wrapping_add));
        }
        std::thread::sleep(Duration::from_millis(every_ms - ms));
    };
    (0..worker.pulse_s).for_each(|_| pulse(50, 1_000));
    (0..worker.trickle_s / 5).for_each(|_| pulse(20, 5_000));
    if worker.history_s > 0 {
        let id = args.windows(2).find(|two| two[0] == "--session-id").context("a conversation")?[1].as_str();
        let dir = std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").context("CLAUDE_CONFIG_DIR is not set")?).join("projects").join("work");
        std::fs::create_dir_all(&dir)?;
        for _ in 0..worker.history_s {
            writeln!(std::fs::File::options().create(true).append(true).open(dir.join(format!("{id}.jsonl")))?, "{{\"type\":\"assistant\"}}")?;
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    if let Some(log) = &worker.play {
        crate::fake_part::play(log)?;
    }
    if let Some(name) = &worker.report_env {
        let line = std::env::var(name)?;
        std::fs::write(run_dir()?.join("report.json"), serde_json::json!({"result": "done", "line": line}).to_string())?;
    }
    let starts = worker.append.as_ref().map(std::fs::read_to_string).transpose()?.map_or(1, |text| text.lines().count());
    match worker.reports.get(starts.saturating_sub(1)).or(worker.reports.last()).or(worker.report.as_ref()) {
        None => {}
        Some(serde_json::Value::String(text)) => std::fs::write(run_dir()?.join("report.json"), text)?,
        Some(report) => std::fs::write(run_dir()?.join("report.json"), report.to_string())?,
    }
    std::process::exit(worker.exit)
}

pub fn run_dir() -> Result<std::path::PathBuf> {
    std::env::var_os("ATELIER_RUN_DIR").map(Into::into).context("ATELIER_RUN_DIR is not set")
}

/// `works-check RUN FLAG…`: a check program; each FLAG is printed when the run
/// folder is its working folder too, and `fail` ends it with code 3.
/// `works-look LOG`: the program of a loop ([`crate::fake_part::look`]).
/// `works-start EXE RUN`: starts a runner as the service does (in a job that
/// ends with this process), and ends at once.
pub fn tool(words: &[&str]) -> Result<()> {
    match words {
        ["works-check", _, "fail"] => std::process::exit(3),
        ["works-check", run, flags @ ..] => {
            let here = std::env::current_dir()?.canonicalize()?;
            if here == Path::new(run).canonicalize()? && here.join("run.json").is_file() {
                flags.iter().for_each(|flag| println!("{flag}"));
            } else {
                println!("not in the run folder");
            }
        }
        ["works-start", exe, dir] => {
            canvas_sys::process::contain_descendants()?;
            spawn::start(Path::new(exe), Path::new(dir))?;
        }
        ["works-look", log] => crate::fake_part::look(Path::new(log))?,
        _ => anyhow::bail!("unknown"),
    }
    Ok(())
}
