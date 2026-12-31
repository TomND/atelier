//! The time of tests. With `ATELIER_FAKE_COPILOT=1` and `ATELIER_TEST_CLOCK`
//! (a file) all processes of a sandbox live in the time that the file gives,
//! so that a test sees 30 days in minutes. Without both there is only the
//! real time, and the file has no effect.
//!
//! The file is one line, `real wall awake rate`: at the real time `real` (Unix
//! ms) the wall clock said `wall` and the computer had been awake for `awake`
//! ms; since then both run `rate` times as fast. A later `wall` with the same
//! `awake` is a computer that slept.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const ENV: &str = "ATELIER_TEST_CLOCK";
/// How long a read file counts.
const FRESH: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub real: u64,
    pub wall: u64,
    pub awake: u64,
    pub rate: u64,
}

impl Line {
    fn parse(text: &str) -> Option<Line> {
        // The end of the line shows that all of it is there.
        let mut words = text.strip_suffix('\n')?.split(' ').map(|word| word.parse::<u64>().ok());
        let line = Line { real: words.next()??, wall: words.next()??, awake: words.next()??, rate: words.next()?? };
        (words.next().is_none() && line.rate > 0).then_some(line)
    }

    /// The same clock, read at `real`.
    pub fn at(self, real: u64) -> Line {
        let passed = real.saturating_sub(self.real).saturating_mul(self.rate);
        Line { real, wall: self.wall + passed, awake: self.awake + passed, ..self }
    }

    /// Replaces the file in one step.
    pub fn write(&self, file: &Path) -> std::io::Result<()> {
        let new = file.with_extension("new");
        std::fs::write(&new, format!("{} {} {} {}\n", self.real, self.wall, self.awake, self.rate))?;
        std::fs::rename(new, file)
    }
}

fn file() -> Option<&'static PathBuf> {
    static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
    FILE.get_or_init(|| std::env::var_os(ENV).filter(|_| std::env::var("ATELIER_FAKE_COPILOT").is_ok_and(|on| on == "1")).map(PathBuf::from)).as_ref()
}

/// The last line that could be read: a file that is gone or half written
/// changes nothing.
fn line() -> Option<Line> {
    static LAST: Mutex<Option<(Instant, Line)>> = Mutex::new(None);
    let file = file()?;
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, line)) = *last
        && at.elapsed() < FRESH
    {
        return Some(line);
    }
    let read = std::fs::read_to_string(file).ok().and_then(|text| Line::parse(&text)).or(last.map(|(_, line)| line))?;
    *last = Some((Instant::now(), read));
    Some(read)
}

pub fn real_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Wall time in Unix milliseconds.
pub fn wall_ms() -> u64 {
    line().map_or_else(real_ms, |line| line.at(real_ms()).wall)
}

/// How long the computer was awake since `start`, a moment of this process. It
/// never goes back.
pub fn mono_ms(start: Instant) -> u64 {
    static MOST: AtomicU64 = AtomicU64::new(0);
    match line() {
        None => start.elapsed().as_millis() as u64,
        Some(line) => {
            let now = line.at(real_ms()).awake;
            MOST.fetch_max(now, Ordering::Relaxed).max(now)
        }
    }
}

/// An error while the disk of the test is full: a file with the name of the
/// clock and `.full` is there. The writers of the service's own files ask it.
pub fn room() -> std::io::Result<()> {
    match file() {
        Some(clock) if clock.with_extension("full").exists() => Err(std::io::ErrorKind::StorageFull.into()),
        _ => Ok(()),
    }
}

/// A note of a process for the test: a file with the name of the clock and
/// `name`. Without a test, nothing is made or written.
pub fn note(name: &str, text: impl FnOnce() -> String) {
    if let Some(clock) = file() {
        let _ = std::fs::write(clock.with_extension(name), text());
    }
}

/// A wait of the service, as long as it is in the time of the test.
pub fn wait(real: Duration) -> Duration {
    line().map_or(real, |line| (real / line.rate.min(1_000) as u32).max(Duration::from_millis(50)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_runs_on_and_a_torn_one_is_none() {
        let line = Line::parse("1000 50000 200 60\n").unwrap();
        assert_eq!(line.at(1_010), Line { real: 1_010, wall: 50_600, awake: 800, rate: 60 });
        assert_eq!(line.at(900).wall, 50_000, "never back");
        for torn in ["", "1000 50000 200 6", "1000 50000 200\n", "1000 50000 200 0\n", "1 2 3 4 5\n", "a b c d\n"] {
            assert_eq!(Line::parse(torn), None, "{torn:?}");
        }
    }

    #[test]
    fn without_a_test_it_is_the_real_time() {
        assert!(file().is_none());
        assert!(wall_ms().abs_diff(real_ms()) < 5_000);
        assert_eq!(wait(Duration::from_secs(1)), Duration::from_secs(1));
    }
}
