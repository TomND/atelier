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
