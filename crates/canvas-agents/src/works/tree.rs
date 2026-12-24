//! The processes of one run: what the runner started, and what that started.
//! Every process is named by its pid **and** identity, so a number that the
//! system gave to somebody else is never counted, and never ended.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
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
    /// It, or one above it, is a program that no clean-up ends, or belongs to
    /// the service or another run. It stays so when the one above it ends.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

impl Proc {
    pub fn now(pid: u32, name: &str) -> Option<Proc> {
        Some(Proc { pid, identity: process::identity(pid)?, name: name.to_owned(), kept: false })
    }

    pub fn runs(&self) -> bool {
        process::is(self.pid, &self.identity)
    }

    /// The system says that it ended. What the system does not say is alive.
    pub fn gone(&self) -> bool {
        process::life(self.pid, &self.identity) == process::Life::Gone
    }

    fn end(&self) {
        process::kill_if(self.pid, &self.identity);
    }
}

/// The service of the data home and the runners of its other runs. A worker
/// can start the service with a command, and that service starts others: they
/// are below the run, and still not of it. An error: nobody knows them, so
/// nothing may be ended.
pub(super) fn outside(dir: &Path) -> io::Result<Vec<Proc>> {
    let mut found = Vec::new();
    // <home>/works/<key>/runs/<id>
    let mut above = dir.ancestors().skip(3);
    let (Some(works), Some(home)) = (above.next(), above.next()) else { return Ok(found) };
    if let Some(service) = super::spawn::read::<crate::reports::Alive>(&crate::reports::dir(home).join("service.json"))?
        && service.runs()
        && let Some(proc) = Proc::now(service.pid, "")
    {
        found.push(proc);
    }
    let own = super::spawn::record_path(dir);
    for key in entries(works)? {
        for record in entries(&key.join(super::spawn::LIVE))? {
            if record == own || record.extension().is_none_or(|e| e != "json" && e != "helper") {
                continue;
            }
            // One that ends in this moment takes its record away.
            if let Some(claim) = super::spawn::read::<super::spawn::Claim>(&record)? {
                found.push(Proc { pid: claim.pid, identity: claim.identity, ..Proc::default() });
            }
        }
    }
    found.retain(|proc| proc.pid != 0 && !proc.gone());
    Ok(found)
}

/// What is in a folder; one that is not there has nothing.
pub(super) fn entries(dir: &Path) -> io::Result<Vec<PathBuf>> {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries.map(|entry| entry.map(|entry| entry.path())).collect(),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// `procs` with the names that they have now, for a person.
pub(super) fn named(procs: &[Proc]) -> Vec<Proc> {
    let table = table();
    procs
        .iter()
        .map(|p| {
            let name = Some(table.name(p.pid)).filter(|name| !name.is_empty()).unwrap_or(&p.name);
            Proc { name: if name.is_empty() { "name not known".into() } else { name.to_owned() }, ..p.clone() }
        })
        .collect()
}

/// Whether a clean-up leaves a program of this name alone. Names compare
/// without case and `.exe`; Linux keeps only 15 bytes of a name.
pub fn spared(name: &str, never_stop: &[String]) -> bool {
    let plain = |name: &str| {
        let name = name.to_lowercase();
        name.strip_suffix(".exe").unwrap_or(&name).to_owned()
    };
    let name = plain(name);
    never_stop.iter().map(|n| plain(n)).any(|n| {
        n == name || cfg!(target_os = "linux") && n.as_bytes().get(..15).is_some_and(|short| String::from_utf8_lossy(short) == name)
    })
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

    /// The process that started `pid`, when it lives. A younger one only has
    /// the number.
    fn parent(&self, pid: u32) -> Option<u32> {
        let (_, parent) = *self.pairs.iter().find(|(at, _)| *at == pid)?;
        let older = process::process_start_ms(parent)? <= process::process_start_ms(pid)?;
        (parent != 0 && parent != pid && older).then_some(parent)
    }

    /// What `root` started, itself not included.
    fn below(&self, root: u32, started: u64) -> Vec<u32> {
        process::tree_started(root, started, &self.pairs, process::process_start_ms, std::process::id()).into_iter().map(|(pid, _)| pid).filter(|pid| *pid != root).collect()
    }
}

/// Whose a process is, by the ones above it that live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Whose {
    /// The run's: the runner is above it.
    Run,
    /// No clean-up ends it ([`Proc::kept`]).
    Kept,
    /// Nobody above it tells.
    Open,
    /// Its name, or one above it, cannot be read now.
    Unread,
}

/// Who decides whose a process is.
struct Rules<'a> {
    runner: u32,
    /// Processes that the runner saw as its own. When the runner is dead, its
    /// orphans on Linux have the service as their parent.
    ours: Vec<u32>,
    /// [`outside`].
    outside: &'a [Proc],
    /// Processes that were protected before.
    kept: Vec<Proc>,
    never_stop: &'a [String],
}

/// Goes up from `pid`: what comes first, the runner or a protected process,
/// decides.
fn whose(table: &Table, pid: u32, rules: &Rules) -> Whose {
    let is = |list: &[Proc], at: u32| list.iter().any(|p| p.pid == at && !p.gone());
    let mut at = pid;
    let mut ours = false;
    for _ in 0..64 {
        // The runner first: the service stands above it.
        if at == rules.runner {
            return Whose::Run;
        }
        if is(rules.outside, at) {
            return if ours { Whose::Run } else { Whose::Kept };
        }
        if is(&rules.kept, at) {
            return Whose::Kept;
        }
        match table.names.get(&at) {
            Some(name) if spared(name, rules.never_stop) => return Whose::Kept,
            Some(name) if !name.is_empty() || rules.never_stop.is_empty() => {}
            // It started after the table was read.
            _ => return Whose::Unread,
        }
        ours |= rules.ours.contains(&at);
        match table.parent(at) {
            Some(parent) => at = parent,
            None => break,
        }
    }
    if ours { Whose::Run } else { Whose::Open }
}

/// Whose `pid` is for a run whose runner is `runner`, now.
pub(super) fn whose_now(dir: &Path, pid: u32, runner: u32) -> io::Result<Whose> {
    let outside = outside(dir)?;
    Ok(whose(&table(), pid, &Rules { runner, ours: Vec::new(), outside: &outside, kept: Vec::new(), never_stop: &[] }))
}

/// The runner's view of everything below itself.
pub struct Tree {
    dir: PathBuf,
    never_stop: Vec<String>,
    outside: Vec<Proc>,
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
    #[cfg(test)]
    pub(super) fn followed_any_child(&self) -> bool {
        !self.children.is_empty()
    }

    /// For this process, the runner of `dir`, before it starts anything.
    pub fn of_this_process(dir: &Path, never_stop: &[String]) -> Tree {
        Tree {
            dir: dir.to_owned(),
            never_stop: never_stop.to_vec(),
            outside: Vec::new(),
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
        // Those of the last look stay when they cannot be read now; `end` asks again.
        if let Ok(outside) = outside(&self.dir) {
            self.outside = outside;
        }
        let kept = self.seen.values().map(|(proc, _)| proc).filter(|p| p.kept).cloned().collect();
        let rules = Rules { runner: me, ours: Vec::new(), outside: &self.outside, kept, never_stop: &self.never_stop };
        let mut now = BTreeMap::new();
        for mut proc in pids.into_iter().filter(|pid| *pid != 0 && *pid != me).filter_map(|pid| Proc::now(pid, table.name(pid))) {
            let cpu = process::process_usage(Some(proc.pid)).cpu_ms;
            proc.kept = !self.children.contains(&proc.pid) && whose(&table, proc.pid, &rules) == Whose::Kept;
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
        // One that the system does not show and does not call ended is still there.
        let hidden: Vec<u32> = self.seen.values().filter(|(proc, _)| !proc.gone()).map(|(proc, _)| proc.pid).collect();
        for pid in hidden {
            now.extend(self.seen.remove_entry(&pid));
        }
        self.past_cpu += self.seen.values().map(|(_, cpu)| cpu).sum::<u64>();
        self.seen = now;
        self.seen.values().map(|(proc, _)| proc.clone()).collect()
    }

    /// Processor time of all processes so far; it never falls.
    pub fn cpu_ms(&self) -> u64 {
        self.past_cpu + self.seen.values().map(|(_, cpu)| cpu).sum::<u64>()
    }

    /// Ends everything of the run but what is [`Proc::kept`], for at most
    /// `limit`; gives what still runs then.
    pub fn end(&mut self, helpers: &[Proc], limit: Duration) -> Vec<Proc> {
        let end = Instant::now() + limit;
        let me = std::process::id();
        loop {
            // Without a list of the service and the other runs nothing is ended.
            let known = outside(&self.dir);
            let mut left: Vec<(Proc, Whose)> = Vec::new();
            let mine = self.look();
            let table = table();
            let kept = mine.iter().filter(|p| p.kept).cloned().collect();
            let rules = Rules { runner: me, ours: Vec::new(), outside: known.as_deref().unwrap_or_default(), kept, never_stop: &self.never_stop };
            for proc in mine.into_iter().chain(helpers.iter().cloned()) {
                if proc.kept || proc.gone() {
                    continue;
                }
                let whose = if self.children.contains(&proc.pid) { Whose::Run } else { whose(&table, proc.pid, &rules) };
                if whose != Whose::Kept {
                    left.push((proc, whose));
                }
            }
            if left.is_empty() || Instant::now() > end {
                return left.into_iter().map(|(proc, _)| proc).collect();
            }
            if known.is_ok() {
                left.iter().filter(|(_, whose)| *whose != Whose::Unread).for_each(|(proc, _)| proc.end());
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

/// The one place where the wall clock decides about a start: Windows and macOS
/// know no other time of it. So a correction of the clock by up to this much,
/// just after the runner started, does not leave a process of the run behind.
/// Linux counts from the boot and needs nothing.
const SET_BACK_MS: i64 = if cfg!(target_os = "linux") { 0 } else { 3_000 };

/// What another process knows of a run: enough to end it.
pub struct Known<'a> {
    pub runner: Proc,
    pub agent: Option<Proc>,
    pub others: Vec<Proc>,
    /// So long after its own start the runner can have started something (ms).
    pub worked_ms: u64,
    pub never_stop: &'a [String],
    /// [`outside`].
    pub outside: Vec<Proc>,
    /// Ends nothing, only says what is left: nobody knows what must live on.
    pub only_look: bool,
}

/// Ends all processes of a run, the runner first, so that nothing starts
/// again; gives those that still run after `limit`, also the ones of which
/// the system does not say that they ended. `save` gets all processes of the
/// run when there are new ones, before any of them ends.
pub fn end_run(known: &Known, limit: Duration, save: impl Fn(Vec<Proc>)) -> Vec<Proc> {
    let me = std::process::id();
    let end = Instant::now() + limit;
    // Only what runs now; one that ends below stays in the list for a moment,
    // so that its children are still found.
    let mut found: BTreeMap<u32, (Proc, u64)> = BTreeMap::new();
    let add = |found: &mut BTreeMap<u32, (Proc, u64)>, proc: Proc| {
        if proc.pid != me && proc.pid != 0 && !proc.gone() {
            // Without a start time it has no children that can be named.
            let started = process::process_start_ms(proc.pid).unwrap_or(u64::MAX);
            found.entry(proc.pid).or_insert((proc, started));
        }
    };
    // A process that is older than the run is not of it, whatever a file says:
    // with it, all that it started would end.
    let others: Vec<Proc> = known.others.iter().filter(|p| p.pid > 1 && process::start_gap_ms(&known.runner.identity, &p.identity).is_some_and(|gap| gap >= -SET_BACK_MS)).cloned().collect();
    let always: Vec<u32> = [Some(&known.runner), known.agent.as_ref()].into_iter().flatten().map(|p| p.pid).collect();
    let mut ours: Vec<u32> = always.clone();
    ours.extend(others.iter().filter(|p| !p.kept && !p.gone()).map(|p| p.pid));
    let mut quiet = 0;
    let mut saved = 0;
    loop {
        let table = table();
        for proc in [Some(&known.runner), known.agent.as_ref()].into_iter().flatten().chain(&others) {
            add(&mut found, proc.clone());
        }
        for pid in orphans(known, &table) {
            if let Some(proc) = Proc::now(pid, table.name(pid)) {
                add(&mut found, proc);
                ours.push(pid);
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
        let kept = found.values().map(|(proc, _)| proc).filter(|p| p.kept).cloned().collect();
        let rules = Rules { runner: known.runner.pid, ours: ours.clone(), outside: &known.outside, kept, never_stop: known.never_stop };
        let mut left: Vec<Proc> = Vec::new();
        let mut unread: Vec<u32> = Vec::new();
        for (proc, _) in found.values_mut().filter(|(proc, _)| !proc.kept && !proc.gone()) {
            let whose = if always.contains(&proc.pid) { Whose::Run } else { whose(&table, proc.pid, &rules) };
            match whose {
                // Also when the one above it ends later.
                Whose::Kept => {
                    proc.kept = true;
                    continue;
                }
                Whose::Unread => unread.push(proc.pid),
                Whose::Run | Whose::Open => {}
            }
            left.push(proc.clone());
        }
        quiet = if left.is_empty() { quiet + 1 } else { 0 };
        if quiet == 2 || !left.is_empty() && Instant::now() > end {
            return left;
        }
        if known.only_look && !left.is_empty() {
            return left;
        }
        // Nothing leaves `found`.
        if found.len() > saved {
            saved = found.len();
            save(found.values().map(|(proc, _)| proc.clone()).collect());
        }
        left.sort_by_key(|p| p.pid != known.runner.pid);
        left.iter().filter(|p| !unread.contains(&p.pid)).for_each(Proc::end);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Processes that a dead runner left and that no file names. Its number can
/// belong to somebody else by now, so only what started while it lived counts.
fn orphans(known: &Known, table: &Table) -> Vec<u32> {
    let runner = known.runner.pid;
    // Somebody else has the number now, and what started since then is theirs.
    let theirs = known.runner.gone().then(|| process::identity(runner)).flatten();
    let ours = |pid: u32| {
        let Some(one) = process::identity(pid) else { return false };
        process::start_gap_ms(&known.runner.identity, &one).is_some_and(|gap| (-SET_BACK_MS..=known.worked_ms as i64).contains(&gap)) && theirs.as_ref().is_none_or(|since| process::start_gap_ms(&one, since).is_some_and(|gap| gap > 0))
    };
    #[cfg(unix)]
    {
        // No system gives the number of a session away while the session lives.
        if theirs.is_some() {
            return Vec::new();
        }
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
    fn whose_a_process_is() {
        let me = std::process::id();
        let mine = Proc::now(me, "").unwrap();
        // Real start times are needed, so every number here is this process's own or nobody's.
        let table = Table { names: [(me, "atelier.exe".to_owned())].into(), pairs: vec![(me, 0)] };
        let ask = |pid: u32, runner: u32, ours: &[u32], outside: &[Proc], kept: &[Proc], name: &str| whose(&table, pid, &Rules { runner, ours: ours.to_vec(), outside, kept: kept.to_vec(), never_stop: &[name.to_owned()] });
        let mine = [mine];
        assert_eq!(ask(me, me, &[], &mine, &[], "atelier"), Whose::Run, "the runner is below the service and not of it");
        assert_eq!(ask(me, 7, &[], &mine, &[], "x"), Whose::Kept);
        assert_eq!(ask(me, 7, &[], &[], &mine, "x"), Whose::Kept);
        assert_eq!(ask(me, 7, &[me], &[], &[], "atelier"), Whose::Kept, "a protected name");
        assert_eq!((ask(me, 7, &[me], &[], &[], "x"), ask(me, 7, &[], &[], &[], "x")), (Whose::Run, Whose::Open));
        assert_eq!(ask(7, me, &[], &[], &[], "x"), Whose::Unread, "it is not in the table yet");
    }

    #[test]
    fn nobody_is_outside_when_the_list_cannot_be_read() {
        let temp = crate::works::testing::Temp::new("outside");
        let run = temp.join("works").join("paint-app-1").join("runs").join("r1");
        assert_eq!(outside(&run).unwrap(), []);
        let live = temp.join("works").join("todo-bot-1").join("live");
        std::fs::create_dir_all(&live).unwrap();
        let mine = Proc::now(std::process::id(), "").unwrap();
        std::fs::write(live.join("r1.json"), serde_json::json!({"v": 1, "pid": mine.pid, "identity": mine.identity}).to_string()).unwrap();
        assert_eq!(outside(&run).unwrap(), [mine]);
        std::fs::write(live.join("r2.json"), "{\"pid\":").unwrap();
        assert!(outside(&run).is_err());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_protected_name_can_be_cut_in_the_middle_of_a_character() {
        let name = "paint-helper-1é";
        let short = String::from_utf8_lossy(&name.as_bytes()[..15]);
        assert!(spared(&short, &[name.into()]));
        assert!(!spared(&short, &["other-program-1é".into()]));
    }

    #[test]
    fn names_of_programs_that_stay() {
        let stay = ["adb".to_owned(), "Paint-App.exe".to_owned()];
        assert!(spared("adb.exe", &stay) && spared("ADB", &stay) && spared("paint-app", &stay));
        assert!(!spared("adb2", &stay) && !spared("", &stay) && !spared("adb", &[]));
        assert_eq!(spared("a-long-program-", &["a-long-program-name".into()]), cfg!(target_os = "linux"));
    }
}
