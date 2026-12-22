//! The processes of one run: what the runner started, and what that started.
//! Every process is named by its pid **and** identity, so a number that the
//! system gave to somebody else is never counted, and never ended.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use canvas_sys::process;
use serde::{Deserialize, Serialize};

/// One process (in `child.json` and `tree.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Proc {
    pub pid: u32,
    /// `canvas_sys::process::identity`.
    pub identity: String,
    /// Lowercase, as the system's table has it.
    pub name: String,
}

impl Proc {
    pub fn now(pid: u32, name: &str) -> Option<Proc> {
        Some(Proc { pid, identity: process::identity(pid)?, name: name.to_owned() })
    }

    pub fn runs(&self) -> bool {
        process::is(self.pid, &self.identity)
    }

    fn end(&self) {
        process::kill_if(self.pid, &self.identity);
    }
}

/// Whether a clean-up leaves a program of this name alone. Names compare
/// without case and `.exe`; Linux keeps only 15 characters of a name.
pub fn spared(name: &str, never_stop: &[String]) -> bool {
    let plain = |name: &str| {
        let name = name.to_lowercase();
        name.strip_suffix(".exe").unwrap_or(&name).to_owned()
    };
    let name = plain(name);
    never_stop.iter().map(|n| plain(n)).any(|n| n == name || cfg!(target_os = "linux") && name.len() == 15 && n.starts_with(&name))
}

/// The process table once: names, and (pid, parent).
struct Table {
    names: HashMap<u32, String>,
    pairs: Vec<(u32, u32)>,
}

fn table() -> Table {
    let rows = process::process_entries();
    Table { pairs: rows.iter().map(|(pid, parent, _)| (*pid, *parent)).collect(), names: rows.into_iter().map(|(pid, _, name)| (pid, name)).collect() }
}

impl Table {
    fn name(&self, pid: u32) -> &str {
        self.names.get(&pid).map(String::as_str).unwrap_or_default()
    }

    /// What `root` started, itself not included.
    fn below(&self, root: u32, started: u64) -> Vec<u32> {
        process::tree_started(root, started, &self.pairs, process::process_start_ms, std::process::id()).into_iter().map(|(pid, _)| pid).filter(|pid| *pid != root).collect()
    }
}

/// The runner's view of everything below itself.
pub struct Tree {
    started: u64,
    /// Started by the runner itself, which waits for them.
    children: Vec<u32>,
    seen: BTreeMap<u32, (Proc, u64)>,
    /// Processor time of the processes that ended.
    past_cpu: u64,
    #[cfg(windows)]
    job: Option<process::TreeJob>,
}

impl Tree {
    /// For this process, before it starts anything.
    pub fn of_this_process() -> Tree {
        Tree {
            started: process::process_start_ms(std::process::id()).unwrap_or_default(),
            children: Vec::new(),
            seen: BTreeMap::new(),
            past_cpu: 0,
            #[cfg(windows)]
            job: None,
        }
    }

    /// Follows `child` also when the processes between it and its descendants
    /// have ended (Windows: a job; Unix: the session and the subreaper do it).
    pub fn follow(&mut self, child: &std::process::Child) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            self.job = process::TreeJob::new(child.as_raw_handle()).ok();
        }
        self.children.push(child.id());
        if let Some(proc) = Proc::now(child.id(), "") {
            self.seen.insert(proc.pid, (proc, 0));
        }
    }

    /// Looks again; gives the processes that run now.
    pub fn look(&mut self) -> Vec<Proc> {
        let me = std::process::id();
        let table = table();
        let mut pids = table.below(me, self.started);
        #[cfg(windows)]
        pids.extend(self.job.iter().flat_map(|job| job.pids()));
        // Orphans come to this process (Linux); one that ended waits for us.
        #[cfg(unix)]
        for (pid, _) in table.pairs.iter().filter(|(pid, parent)| *parent == me && !self.children.contains(pid)) {
            process::reap(*pid);
        }
        #[cfg(unix)]
        pids.extend(table.names.keys().copied().filter(|pid| process::session_of(*pid) == Some(me)));
        // One that broke away has other parents, but it is still ours; what it started is too.
        for (proc, _) in self.seen.values() {
            if let Some(started) = process::process_start_ms(proc.pid).filter(|_| proc.runs()) {
                pids.push(proc.pid);
                pids.extend(table.below(proc.pid, started));
            }
        }
        pids.sort_unstable();
        pids.dedup();
        let mut now = BTreeMap::new();
        for proc in pids.into_iter().filter(|pid| *pid != 0 && *pid != me).filter_map(|pid| Proc::now(pid, table.name(pid))) {
            let cpu = process::process_usage(Some(proc.pid)).cpu_ms;
            let before = match self.seen.remove(&proc.pid) {
                Some((seen, cpu)) if seen.identity == proc.identity => cpu,
                // The number has another process now.
                other => {
                    self.past_cpu += other.map_or(0, |(_, cpu)| cpu);
                    0
                }
            };
            now.insert(proc.pid, (proc, cpu.max(before)));
        }
        self.past_cpu += self.seen.values().map(|(_, cpu)| cpu).sum::<u64>();
        self.seen = now;
        self.seen.values().map(|(proc, _)| proc.clone()).collect()
    }

    /// Processor time of all processes so far; it never falls.
    pub fn cpu_ms(&self) -> u64 {
        self.past_cpu + self.seen.values().map(|(_, cpu)| cpu).sum::<u64>()
    }

    /// Ends everything but the programs of `never_stop`; at most `limit`.
    pub fn end(&mut self, never_stop: &[String], helpers: &[Proc], limit: Duration) {
        let end = Instant::now() + limit;
        loop {
            let mut left: Vec<Proc> = self.look().into_iter().filter(|p| !spared(&p.name, never_stop)).collect();
            let table = table();
            left.extend(helpers.iter().filter(|h| h.runs() && !spared(table.name(h.pid), never_stop)).cloned());
            if left.is_empty() || Instant::now() > end {
                return;
            }
            left.iter().for_each(Proc::end);
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

/// What another process knows of a run: enough to end it.
pub struct Known<'a> {
    pub runner: Proc,
    pub agent: Option<Proc>,
    pub others: Vec<Proc>,
    /// Between these wall times (ms) the runner can have started something.
    pub window: (u64, u64),
    pub never_stop: &'a [String],
}

/// Ends all processes of a run, the runner first, so that nothing starts
/// again; gives those that still run after `limit`.
pub fn end_run(known: &Known, limit: Duration) -> Vec<Proc> {
    let me = std::process::id();
    let end = Instant::now() + limit;
    // Only what runs now; one that ends below stays in the list for a moment,
    // so that its children are still found.
    let mut found: BTreeMap<u32, (Proc, u64)> = BTreeMap::new();
    let add = |found: &mut BTreeMap<u32, (Proc, u64)>, proc: Proc| {
        if let Some(started) = process::process_start_ms(proc.pid).filter(|_| proc.pid != me && proc.runs()) {
            found.entry(proc.pid).or_insert((proc, started));
        }
    };
    let always: Vec<u32> = [Some(&known.runner), known.agent.as_ref()].into_iter().flatten().map(|p| p.pid).collect();
    let mut quiet = 0;
    loop {
        let table = table();
        for proc in [Some(&known.runner), known.agent.as_ref()].into_iter().flatten().chain(&known.others) {
            add(&mut found, proc.clone());
        }
        for pid in orphans(known, &table) {
            if let Some(proc) = Proc::now(pid, table.name(pid)) {
                add(&mut found, proc);
            }
        }
        let roots: Vec<(u32, u64)> = found.values().map(|(proc, started)| (proc.pid, *started)).collect();
        for (root, started) in roots {
            for pid in table.below(root, started) {
                if let Some(proc) = Proc::now(pid, table.name(pid)) {
                    add(&mut found, proc);
                }
            }
        }
        let mut left: Vec<Proc> = found.values().map(|(proc, _)| proc).filter(|p| p.runs() && (always.contains(&p.pid) || !spared(table.name(p.pid), known.never_stop))).cloned().collect();
        quiet = if left.is_empty() { quiet + 1 } else { 0 };
        if quiet == 2 || !left.is_empty() && Instant::now() > end {
            return left;
        }
        left.sort_by_key(|p| p.pid != known.runner.pid);
        left.iter().for_each(Proc::end);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Processes that a dead runner left and that no file names. Its number can
/// belong to somebody else by now, so only what started while it lived counts.
fn orphans(known: &Known, table: &Table) -> Vec<u32> {
    let runner = known.runner.pid;
    let ours = |pid: u32| process::process_start_ms(pid).is_some_and(|started| (known.window.0..=known.window.1).contains(&started));
    #[cfg(unix)]
    {
        table.names.keys().copied().filter(|pid| *pid != runner && process::session_of(*pid) == Some(runner) && ours(*pid)).collect()
    }
    // The runner can die between the start of the agent and `child.json`.
    #[cfg(windows)]
    {
        if known.agent.is_some() {
            return Vec::new();
        }
        table.pairs.iter().filter(|(pid, parent)| *parent == runner && *pid != runner && ours(*pid)).map(|(pid, _)| *pid).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_programs_that_stay() {
        let stay = ["adb".to_owned(), "Paint-App.exe".to_owned()];
        assert!(spared("adb.exe", &stay) && spared("ADB", &stay) && spared("paint-app", &stay));
        assert!(!spared("adb2", &stay) && !spared("", &stay) && !spared("adb", &[]));
        assert_eq!(spared("a-long-program-", &["a-long-program-name".into()]), cfg!(target_os = "linux"));
    }
}
