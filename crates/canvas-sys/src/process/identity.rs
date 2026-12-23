//! Which process a pid names, in a text that a clock change cannot move: what
//! a file on disk keeps to find a process again, or to end it and no other.
//!
//! Windows and macOS keep the start time with the process, so it is the text.
//! Linux counts the start in ticks since the boot; [`super::process_start_ms`]
//! adds the boot's wall time, which moves when the clock is set, so the text
//! here is the boot's id and the ticks.

/// The process that `pid` names now (`None`: it ended, also when nobody has
/// reaped it yet, or it cannot be read).
pub fn identity(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        super::os::boot_and_ticks(pid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        super::process_start_ms(pid).map(|ms| ms.to_string())
    }
}

/// How much later the process with the identity `later` started than the one
/// with `earlier`, in ms; negative: it started before it. `None`: nobody can
/// say it (another boot, or no identity). Both are of one clock, which is never
/// compared with the wall time: on Linux the ticks of one boot (usually 10 ms),
/// so two starts in one tick are equal, and setting the clock changes nothing.
/// Windows and macOS stamp a process with the wall time of its start: there a
/// clock that is set back between two starts gives them the wrong order.
pub fn start_gap_ms(earlier: &str, later: &str) -> Option<i64> {
    let number = |text: &str| text.parse::<i64>().ok();
    match (earlier.split_once(':'), later.split_once(':')) {
        #[cfg(target_os = "linux")]
        (Some((boot, a)), Some((same, b))) if boot == same && !boot.is_empty() => Some(number(b)?.checked_sub(number(a)?)?.saturating_mul(1_000) / super::os::ticks_per_second() as i64),
        #[cfg(not(target_os = "linux"))]
        (None, None) => number(later)?.checked_sub(number(earlier)?),
        _ => None,
    }
}

/// This moment, as the identity of a process that starts now has it: for
/// [`start_gap_ms`], and nothing else.
pub fn clock() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        super::os::boot_and_now()
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|now| now.as_millis().to_string())
    }
}

/// Whether `pid` still is the process that had `identity`.
pub fn is(pid: u32, identity: &str) -> bool {
    !identity.is_empty() && self::identity(pid).as_deref() == Some(identity)
}

/// What is known about the process that had an identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Life {
    Runs,
    /// It ended, or its number is another process's now.
    Gone,
    /// The system does not say it: whoever waits for its end waits on.
    Unknown,
}

/// [`is`] for a decision that must not take "I cannot read it" for "it ended".
pub fn life(pid: u32, identity: &str) -> Life {
    if pid == 0 || identity.is_empty() {
        return Life::Unknown;
    }
    match self::identity(pid) {
        Some(now) if now == identity => Life::Runs,
        Some(_) => Life::Gone,
        None if super::ended(pid) => Life::Gone,
        None => Life::Unknown,
    }
}

/// Kills `pid` alone while it still is the process with `identity`; `false`
/// when it is gone or another process now. The start time is read first, so
/// the kill itself checks once more that the process is the one compared.
pub fn kill_if(pid: u32, identity: &str) -> bool {
    let Some(started) = super::process_start_ms(pid) else { return false };
    is(pid, identity) && super::kill_started(pid, started)
}

/// Processor time of `root` and its descendants (`None`: `root` ended). A
/// process that ends takes its time out of the sum.
pub fn tree_cpu_ms(root: u32) -> Option<u64> {
    super::process_start_ms(root)?;
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for (pid, parent, _) in super::process_entries() {
        children.entry(parent).or_default().push(pid);
    }
    Some(super::process_tree(root, &children).into_iter().map(|pid| super::process_usage(Some(pid)).cpu_ms).sum())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// This test binary as a child: `spin` computes, `rest` waits.
    fn child(mode: &str) -> std::process::Child {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["process::identity::tests::child_process", "--exact", "--ignored", "--nocapture", "--test-threads=1", &format!("child:{mode}")])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    #[ignore = "a child process of the tests here"]
    fn child_process() {
        let Some(mode) = std::env::args().find_map(|a| a.strip_prefix("child:").map(str::to_owned)) else { return };
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if mode == "spin" {
                std::hint::black_box((0..10_000u64).fold(0, u64::wrapping_add));
            } else {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    #[test]
    fn my_identity_is_stable_and_not_my_childs() {
        let me = std::process::id();
        let mine = identity(me).unwrap();
        assert_eq!(identity(me).as_deref(), Some(mine.as_str()));
        assert!(is(me, &mine));
        assert!(!is(me, "") && !is(me, "1"));
        std::thread::sleep(Duration::from_millis(30));
        let mut child = child("rest");
        let of_child = identity(child.id());
        let wrong = kill_if(child.id(), &mine);
        let right = kill_if(child.id(), of_child.as_deref().unwrap_or_default());
        let _ = child.kill();
        child.wait().unwrap();
        assert_ne!(of_child.unwrap(), mine);
        assert!(!wrong, "another process's identity ends nothing");
        assert!(right);
    }

    #[test]
    fn an_unknown_process_is_not_a_gone_one() {
        let me = std::process::id();
        assert_eq!((life(me, &identity(me).unwrap()), life(me, "1")), (Life::Runs, Life::Gone));
        assert_eq!((life(0, "1"), life(me, "")), (Life::Unknown, Life::Unknown));
        let mut child = child("rest");
        let (pid, before) = (child.id(), identity(child.id()).unwrap());
        assert_eq!(life(pid, &before), Life::Runs);
        child.kill().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        // Not reaped yet: a zombie on Unix, an open handle on Windows.
        while life(pid, &before) != Life::Gone && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let unreaped = life(pid, &before);
        child.wait().unwrap();
        assert_eq!((unreaped, life(pid, &before)), (Life::Gone, Life::Gone));
    }

    /// The environment that a process started with (not on Windows).
    #[cfg(unix)]
    #[test]
    fn the_start_environment_of_a_process() {
        let mut child = std::process::Command::new("sleep").arg("20").env("CANVAS_TEST_NAME", "a value=1").spawn().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        let mut value = None;
        while value.is_none() && Instant::now() < end {
            value = crate::process::started_with(child.id(), "CANVAS_TEST_NAME");
        }
        let other = crate::process::started_with(child.id(), "CANVAS_TEST");
        let _ = (child.kill(), child.wait());
        assert_eq!((value.as_deref(), other), (Some("a value=1"), None));
    }

    #[test]
    fn an_ended_process_has_no_identity() {
        let mut child = child("rest");
        let pid = child.id();
        let before = identity(pid).unwrap();
        child.kill().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        // Not reaped yet: a zombie on Unix, an open handle on Windows.
        while identity(pid).is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        let unreaped = identity(pid);
        child.wait().unwrap();
        assert_eq!(unreaped, None);
        assert!(!is(pid, &before) && !kill_if(pid, &before));
        assert_eq!((identity(0), tree_cpu_ms(0)), (None, None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_identity_has_the_boot_and_no_wall_clock() {
        let mine = identity(std::process::id()).unwrap();
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        let (left, ticks) = mine.split_once(':').unwrap();
        assert_eq!(left, boot.trim());
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let field = stat.rsplit_once(')').unwrap().1.split_whitespace().nth(19).unwrap().to_owned();
        assert_eq!(ticks, field);
    }

    #[test]
    fn starts_are_compared_on_their_own_clock() {
        let mine = identity(std::process::id()).unwrap();
        let mut child = child("rest");
        let theirs = identity(child.id()).unwrap();
        let _ = (child.kill(), child.wait());
        let now = clock().unwrap();
        assert!(start_gap_ms(&mine, &theirs).is_some_and(|gap| gap >= 0) && start_gap_ms(&theirs, &mine).is_some_and(|gap| gap <= 0), "{mine} {theirs}");
        // One tick, and on Linux the time since the start is cut to a tick too.
        assert!(start_gap_ms(&theirs, &now).is_some_and(|gap| (-20..60_000).contains(&gap)), "{theirs} {now}");
        for (a, b) in [("", ""), (mine.as_str(), ""), ("x", mine.as_str()), ("another-boot:5", mine.as_str())] {
            assert_eq!(start_gap_ms(a, b), None, "{a} {b}");
        }
        #[cfg(target_os = "linux")]
        assert_eq!((start_gap_ms("b:100", "b:350").map(|gap| gap * super::super::os::ticks_per_second() as i64), start_gap_ms("a:1", "b:2"), start_gap_ms("1", "2")), (Some(250_000), None, None));
        #[cfg(not(target_os = "linux"))]
        assert_eq!((start_gap_ms("100", "350"), start_gap_ms("350", "100")), (Some(250), Some(-250)));
    }

    #[test]
    fn a_busy_child_raises_the_trees_time() {
        let mut child = child("spin");
        let me = std::process::id();
        let end = Instant::now() + Duration::from_secs(20);
        let (mut of_child, mut of_tree) = (0, 0);
        while of_child < 200 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
            of_child = tree_cpu_ms(child.id()).unwrap_or(0);
            of_tree = tree_cpu_ms(me).unwrap_or(0);
        }
        let _ = child.kill();
        child.wait().unwrap();
        assert!(of_child >= 200, "{of_child} ms");
        assert!(of_tree >= of_child, "the parent's tree has the child: {of_tree} and {of_child} ms");
    }
}
