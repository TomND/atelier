//! Small approved programs beside the workers: the emergency program, alerts,
//! guards and meters. Text from outside goes in by standard input, never as an
//! argument, and each program has a limit.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use canvas_sys::process;
use canvas_sys::spawn::CommandExt;

/// More output is read and dropped.
const KEPT: usize = 64 << 10;
/// How long the output may take after the end: a program that lives on can
/// keep the pipe open.
const DRAIN: Duration = Duration::from_millis(500);
/// The end of the line about a program that took too long: nobody knows what
/// it did.
pub(super) const STOPPED: &str = "and was stopped.";

/// Runs `program` (a full path and its arguments) in `cwd` for at most
/// `limit`; gives its output. An error is one line.
pub fn run(program: &[String], cwd: &Path, input: &str, limit: Duration) -> Result<String, String> {
    run_max(program, cwd, input, limit, KEPT)
}

/// [`run`] for a list that must not be cut: more output than `max` is an error.
pub fn whole(program: &[String], cwd: &Path, limit: Duration, max: usize) -> Result<String, String> {
    let text = run_max(program, cwd, "", limit, max + 1)?;
    if text.len() > max { Err(format!("{} gave more than {} KB.", program[0], max >> 10)) } else { Ok(text) }
}

fn run_max(program: &[String], cwd: &Path, input: &str, limit: Duration, max: usize) -> Result<String, String> {
    let (name, args) = program.split_first().ok_or("There is no program.")?;
    let path = Path::new(name);
    if !path.is_absolute() || crate::agents::is_batch(path) {
        return Err(format!("{name} is not the full path of a program."));
    }
    let mut child = Command::new(path)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .no_window()
        .spawn()
        .map_err(|e| format!("{name} cannot be started: {e}"))?;
    let (mut stdin, input) = (child.stdin.take(), input.to_owned());
    // A program that does not read it must not hold this thread.
    std::thread::spawn(move || stdin.as_mut().map(|stdin| stdin.write_all(input.as_bytes())));
    let (out, err) = (kept(child.stdout.take(), max), kept(child.stderr.take(), KEPT));
    let end = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = process::kill_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let text = |from: std::sync::mpsc::Receiver<String>| from.recv_timeout(DRAIN).unwrap_or_default();
    match status {
        Some(status) if status.success() => Ok(text(out)),
        Some(status) => {
            let said = text(err);
            let last = said.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or_default();
            Err(format!("{name} failed ({status}) {}", last.trim().chars().filter(|c| !c.is_control()).take(200).collect::<String>()).trim().to_owned())
        }
        None => Err(format!("{name} did not end in {} s {STOPPED}", limit.as_secs())),
    }
}

fn kept(from: Option<impl Read + Send + 'static>, max: usize) -> std::sync::mpsc::Receiver<String> {
    let (done, end) = channel();
    std::thread::spawn(move || {
        let (mut kept, mut buffer) = (Vec::new(), [0u8; 4096]);
        if let Some(mut from) = from {
            while let Ok(n) = from.read(&mut buffer)
                && n > 0
            {
                let room = max.saturating_sub(kept.len()).min(n);
                kept.extend_from_slice(&buffer[..room]);
            }
        }
        let _ = done.send(String::from_utf8_lossy(&kept).into_owned());
    });
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This test program again, with only `test` of this module.
    fn again(test: &str) -> Vec<String> {
        let exe = std::env::current_exe().unwrap().display().to_string();
        [exe.as_str(), &format!("works::small::tests::{test}"), "--exact", "--ignored", "--nocapture"].map(str::to_owned).to_vec()
    }

    #[test]
    #[ignore = "a program for the tests below, which ends by itself"]
    fn a_program_that_hangs() {
        std::thread::sleep(Duration::from_secs(20));
    }

    #[test]
    #[ignore = "a program for the tests below"]
    fn a_program_that_prints() {
        println!("{}", "x".repeat(3_000));
    }

    #[test]
    fn a_program_that_hangs_is_stopped_at_its_limit() {
        let start = Instant::now();
        let said = run(&again("a_program_that_hangs"), &std::env::temp_dir(), "", Duration::from_millis(300)).unwrap_err();
        assert!(said.contains("was stopped") && start.elapsed() < Duration::from_secs(10), "{said} {:?}", start.elapsed());
    }

    #[test]
    fn a_list_that_would_be_cut_is_an_error() {
        let program = again("a_program_that_prints");
        let (cwd, limit) = (std::env::temp_dir(), Duration::from_secs(20));
        assert!(whole(&program, &cwd, limit, 64 << 10).unwrap().contains("xxx"));
        assert!(whole(&program, &cwd, limit, 1_024).unwrap_err().contains("more than"));
        assert!(run(&["claude".into()], &cwd, "", limit).unwrap_err().contains("full path"));
    }
}
