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
    print: Option<String>,
    /// Prints this many bytes in lines.
    print_bytes: usize,
    /// Prints the own arguments, one on each line.
    print_args: bool,
    /// Prints the value of a variable (`NAME=value`, or `NAME` when it is not set).
    print_env: Vec<String>,
    /// Prints what comes by standard input.
    print_stdin: bool,
    spin_ms: u64,
    sleep_ms: u64,
    /// Written to `report.json` of the run folder: an object, or a text as it is.
    report: Option<serde_json::Value>,
    exit: i32,
}

pub fn run(text: &str, args: &[String]) -> Result<()> {
    let worker: Worker = serde_json::from_str(text)?;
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
    if let Some(helper) = &worker.helper {
        let mut command = below(helper);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        // A job that lets nothing go keeps it below the run, which is right too.
        let child = command.spawn_flags(DETACHED | NO_WINDOW | BREAKAWAY).spawn().or_else(|_| command.spawn_flags(DETACHED | NO_WINDOW).spawn())?;
        helpers::add(&run_dir()?, child.id()).map_err(anyhow::Error::msg)?;
    }
    let mut out = std::io::stdout();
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
    if worker.print_stdin {
        std::io::copy(&mut std::io::stdin(), &mut out)?;
    }
    out.flush()?;
    let end = Instant::now() + Duration::from_millis(worker.spin_ms);
    while Instant::now() < end {
        std::hint::black_box((0..10_000u64).fold(0, u64::wrapping_add));
    }
    std::thread::sleep(Duration::from_millis(worker.sleep_ms));
    match &worker.report {
        None => {}
        Some(serde_json::Value::String(text)) => std::fs::write(run_dir()?.join("report.json"), text)?,
        Some(report) => std::fs::write(run_dir()?.join("report.json"), report.to_string())?,
    }
    std::process::exit(worker.exit)
}

fn run_dir() -> Result<std::path::PathBuf> {
    std::env::var_os("ATELIER_RUN_DIR").map(Into::into).context("ATELIER_RUN_DIR is not set")
}

/// `works-check RUN FLAG…`: a check program; each FLAG is printed when the run
/// folder is its working folder too, and `fail` ends it with code 3.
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
        _ => anyhow::bail!("unknown"),
    }
    Ok(())
}
