//! The watch entry: at sign-in and every 5 minutes the system's scheduler
//! runs `atelier works-watch`, which starts the service again when it is gone.
//!
//! Three things keep it from a start: the service was stopped on purpose, the
//! emergency stop is on, or no factory is connected. It never ends a process:
//! a service that runs and does not answer is a line in Health. A second
//! service for the same instance ends itself, so when nobody can say whether
//! one runs, a start does no harm.

use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use canvas_common::paths::Instance;
use canvas_model::works::LinkState;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::factory::{Defaults, Manifest, Trigger};
use crate::scheduler::{self, NoScheduler, Scheduler};

const EVERY_MS: u64 = 300_000;
/// Three checks did not come.
pub const OLD_MS: u64 = 3 * EVERY_MS + 60_000;
const NAME: &str = "Atelier-Watch";

/// What a check found and did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Done {
    Alive,
    Started,
    StoppedOnPurpose,
    Emergency,
    NoFactory,
    Failed(String),
}

impl std::fmt::Display for Done {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Done::Alive => f.write_str("the service answers"),
            Done::Started => f.write_str("the service was gone and was started"),
            Done::StoppedOnPurpose => f.write_str("the service was stopped on purpose: it is not started"),
            Done::Emergency => f.write_str("the emergency stop is on: nothing is started"),
            Done::NoFactory => f.write_str("no factory is connected"),
            Done::Failed(why) => f.write_str(why),
        }
    }
}

/// The service of an instance, as a client reaches it (`canvas_core::conn`).
pub trait Service {
    fn answers(&self) -> bool;
    /// Starts it and waits until it answers.
    fn start(&self) -> Result<(), String>;
}

/// `<home>/works/watch.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    pub at_ms: u64,
    pub done: Done,
}

fn path(home: &Path) -> PathBuf {
    super::root(home).join("watch.json")
}

/// The last check (`None`: there was none).
pub fn last(home: &Path) -> io::Result<Option<Checked>> {
    match std::fs::read(path(home)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// One run of the entry.
pub fn check(instance: &Instance, service: &dyn Service) -> Done {
    let done = decide(instance, service);
    // A home without factories gets no file.
    if super::root(&instance.home).is_dir() {
        let checked = Checked { at_ms: super::now_ms(), done: done.clone() };
        let _ = canvas_sys::fs::write_private(&path(&instance.home), &serde_json::to_vec(&checked).unwrap_or_default());
    }
    done
}

fn decide(instance: &Instance, service: &dyn Service) -> Done {
    // A list that cannot be read can have a factory.
    if super::connected(&instance.home).is_ok_and(|all| all.is_empty()) {
        return Done::NoFactory;
    }
    if service.answers() {
        return Done::Alive;
    }
    if super::is_there(&super::root(&instance.home).join(super::STOP)) {
        return Done::Emergency;
    }
    if super::is_there(&canvas_common::stopped::path(instance)) {
        return Done::StoppedOnPurpose;
    }
    if let Some(pid) = silent(instance) {
        return Done::Failed(format!("the service (process {pid}) runs and does not answer: `atelier service restart --yes` starts it again"));
    }
    match service.start() {
        Ok(()) => Done::Started,
        Err(why) => Done::Failed(format!("the service could not be started: {why}")),
    }
}

/// The process of a service that did not end and does not answer.
fn silent(instance: &Instance) -> Option<u32> {
    let health = canvas_host::server::read_health(instance)?;
    if health.pid != 0 && crate::reports::announced(&instance.home, health.pid) {
        return Some(health.pid);
    }
    // The file of a service that did not announce itself has no identity: a
    // later owner of the number started after the file, by the wall clock.
    let started = canvas_sys::process::process_start_ms(health.pid)?;
    (health.pid != 0 && started <= health.updated_ms + 2_000).then_some(health.pid)
}

/// The entry's name in the scheduler. Another data home has another entry.
pub fn name(instance: &Instance) -> String {
    let mut name = NAME.to_owned();
    if instance.name != "default" {
        name.push_str(&format!("-{}", instance.name));
    }
    if canvas_common::paths::default_home().map_or(true, |home| home != instance.home) {
        let hash = Sha256::digest(instance.home.to_string_lossy().as_bytes());
        name.push_str(&format!("-{:02x}{:02x}{:02x}{:02x}", hash[0], hash[1], hash[2], hash[3]));
    }
    name
}

/// Whether a scheduled task is a watch entry: no manifest describes it.
pub fn is_entry(name: &str) -> bool {
    name.strip_prefix(NAME).is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

/// The scheduler for the entry of this process. A test's service has none: it
/// must not write in the schedule of the person at this computer.
pub fn system() -> &'static dyn Scheduler {
    let none = canvas_common::env::var("ATELIER_SCHEDULER").is_ok_and(|kind| kind.trim() == "none");
    if none || cfg!(test) || std::env::var_os("ATELIER_FAKE_COPILOT").is_some() { &NoScheduler } else { scheduler::get() }
}

fn has_none(scheduler: &dyn Scheduler) -> bool {
    scheduler.name() == NoScheduler.name()
}

/// The copy of the program that stays at its place over updates.
fn program(instance: &Instance) -> PathBuf {
    instance.home.join("cli").join(canvas_sys::host::exe_name("atelier"))
}

fn words(exe: &Path, instance: &Instance) -> Vec<String> {
    let text = |path: &Path| path.display().to_string();
    vec![text(exe), "works-watch".into(), "--instance".into(), instance.name.clone(), "--home".into(), text(&instance.home), "--sessions-dir".into(), text(&instance.sessions_dir)]
}

/// The entry on Windows. `atelier` is a console program: without the headless
/// console a window would open every 5 minutes.
fn manifest(exe: &Path, instance: &Instance) -> Manifest {
    let console = Path::new(&std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())).join("System32").join("conhost.exe");
    // A backslash before the last quote would hide it.
    let quoted = |word: &String| format!("\"{}{}\"", word, if word.ends_with('\\') { "\\" } else { "" });
    Manifest {
        path: path(&instance.home),
        name: name(instance),
        description: "Starts the Atelier service again when it is gone, for the factories that it runs".into(),
        enabled: true,
        command: console.display().to_string(),
        args: format!("--headless {}", words(exe, instance).iter().map(quoted).collect::<Vec<_>>().join(" ")),
        cwd: instance.home.display().to_string(),
        schedule: vec![Trigger::Logon, Trigger::Every(EVERY_MS, 0)],
        time_limit_ms: EVERY_MS,
        overlap: "ignore".into(),
        restart_every_ms: 60_000,
        start_when_available: true,
        ..Manifest::default()
    }
}

/// The entry for `scheduler`: at sign-in and every 5 minutes, never two at
/// the same time, and the service that it starts outlives it.
pub fn definition(scheduler: &dyn Scheduler, exe: &Path, instance: &Instance) -> String {
    let (name, words) = (name(instance), words(exe, instance));
    match scheduler.name() {
        "launchd" => scheduler::launchd::watch_text(&name, &words, &instance.home, EVERY_MS / 1000),
        "systemd" => scheduler::systemd::watch_text(&name, &words, &instance.home, EVERY_MS / 1000),
        "cron" => scheduler::cron::watch_text(&name, &words, EVERY_MS / 60_000),
        _ => scheduler.render(&manifest(exe, instance), &Defaults::default(), None),
    }
}

/// Installs the entry, or replaces one that is different or that does not run.
pub fn install(instance: &Instance, scheduler: &dyn Scheduler) -> Result<()> {
    if has_none(scheduler) {
        return Ok(());
    }
    let (name, exe) = (name(instance), program(instance));
    anyhow::ensure!(exe.is_file(), "{} is not there", exe.display());
    let wanted = definition(scheduler, &exe, instance);
    let same = match scheduler.definition(&name)? {
        // The Task Scheduler writes the text in its own way.
        Some(have) if scheduler.name() == "Task Scheduler" => {
            let task = scheduler::TaskInfo { name: name.clone(), xml: have, ..Default::default() };
            scheduler.drift(&manifest(&exe, instance), &Defaults::default(), &task).is_empty()
        }
        Some(have) => have == wanted,
        None => false,
    };
    let runs = last(&instance.home).is_ok_and(|last| last.is_some_and(|last| super::now_ms().abs_diff(last.at_ms) < OLD_MS));
    if same && runs { Ok(()) } else { scheduler.register(&name, &wanted).with_context(|| format!("the watch entry {name} cannot be installed")) }
}

pub fn remove(instance: &Instance, scheduler: &dyn Scheduler) -> Result<()> {
    let name = name(instance);
    if has_none(scheduler) || scheduler.definition(&name)?.is_none() {
        return Ok(());
    }
    scheduler.delete(&name).with_context(|| format!("the watch entry {name} cannot be removed"))
}

/// The entry is there while a factory is connected. When nobody can say
/// that, it stays as it is.
pub fn sync(instance: &Instance, scheduler: &dyn Scheduler) -> Result<()> {
    match super::connected(&instance.home) {
        Ok(all) if all.is_empty() => remove(instance, scheduler),
        Ok(_) => install(instance, scheduler),
        Err(e) => Err(e).context("the list of factories cannot be read"),
    }
}

/// The first link of the chain in Health.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchHealth {
    pub state: LinkState,
    pub note: String,
    /// The last check.
    pub seen_ms: u64,
    pub old_after_ms: u64,
}

/// Asks the scheduler: not for the thread of the Keeper.
pub fn health(instance: &Instance, scheduler: &dyn Scheduler, now_ms: u64) -> WatchHealth {
    let last = last(&instance.home);
    let seen_ms = last.as_ref().ok().and_then(|last| last.as_ref()).map_or(0, |last| last.at_ms);
    let (state, note) = if has_none(scheduler) {
        (LinkState::Off, "This computer has no scheduler that Atelier can use: after a crash or a sign-in, start Atelier yourself.".to_owned())
    } else {
        match (scheduler.definition(&name(instance)), last) {
            (Err(e), _) => (LinkState::Late, format!("Nobody can say whether the watch entry is installed: {e:#}")),
            (Ok(None), _) => (LinkState::Bad, "The watch entry is not installed: after a crash, nothing starts Atelier again.".into()),
            (_, Err(e)) => (LinkState::Late, format!("The last check cannot be read: {e}")),
            (_, Ok(None)) => (LinkState::Late, "The watch entry has not run yet.".into()),
            (_, Ok(Some(last))) if now_ms.saturating_sub(last.at_ms) > OLD_MS => (LinkState::Late, format!("The watch entry did not run in the last {} minutes.", now_ms.saturating_sub(last.at_ms) / 60_000)),
            (_, Ok(Some(Checked { done: Done::Failed(why), .. }))) => (LinkState::Bad, format!("At the last check, {why}.")),
            (_, Ok(Some(_))) => (LinkState::Ok, String::new()),
        }
    };
    WatchHealth { state, note, seen_ms, old_after_ms: OLD_MS }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

    use super::*;
    use crate::factory::Imported;
    use crate::scheduler::TaskInfo;
    use crate::works::testing::Temp;
    use crate::works::{Registration, set_connected};

    /// A schedule in memory: no test writes in the real one.
    #[derive(Default)]
    struct Fake {
        tasks: Mutex<BTreeMap<String, String>>,
        written: AtomicU32,
        broken: AtomicBool,
    }

    impl Scheduler for Fake {
        fn name(&self) -> &'static str {
            "cron"
        }
        fn list(&self) -> Result<BTreeMap<String, TaskInfo>> {
            Ok(BTreeMap::new())
        }
        fn definition(&self, name: &str) -> Result<Option<String>> {
            anyhow::ensure!(!self.broken.load(SeqCst), "no answer");
            Ok(self.tasks.lock().unwrap().get(name).cloned())
        }
        fn run(&self, _: &str) -> Result<()> {
            Ok(())
        }
        fn set_enabled(&self, _: &str, _: bool) -> Result<()> {
            Ok(())
        }
        fn register(&self, name: &str, definition: &str) -> Result<()> {
            self.written.fetch_add(1, SeqCst);
            self.tasks.lock().unwrap().insert(name.into(), definition.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<()> {
            self.tasks.lock().unwrap().remove(name);
            Ok(())
        }
        fn render(&self, _: &Manifest, _: &Defaults, _: Option<&TaskInfo>) -> String {
            String::new()
        }
        fn import(&self, _: &TaskInfo) -> Imported {
            Imported::default()
        }
        fn drift(&self, _: &Manifest, _: &Defaults, _: &TaskInfo) -> Vec<String> {
            Vec::new()
        }
        fn importable(&self, _: &TaskInfo) -> bool {
            false
        }
        fn launched_by(&self, _: &TaskInfo, _: &Defaults) -> bool {
            false
        }
    }

    #[derive(Default)]
    struct Local {
        up: Cell<bool>,
        starts: Cell<u32>,
        refuses: bool,
    }

    impl Service for Local {
        fn answers(&self) -> bool {
            self.up.get()
        }
        fn start(&self) -> Result<(), String> {
            self.starts.set(self.starts.get() + 1);
            if self.refuses {
                return Err("no room".into());
            }
            self.up.set(true);
            Ok(())
        }
    }

    fn instance(temp: &Temp) -> Instance {
        let instance = Instance::new(Some("t".into()), Some(temp.join("home")), Some(temp.join("sessions"))).unwrap();
        connect(&instance, 1);
        instance
    }

    fn connect(instance: &Instance, count: usize) {
        let all: Vec<Registration> = (0..count).map(|n| Registration { key: format!("paint-app-{n}"), ..Registration::default() }).collect();
        set_connected(&instance.home, &all).unwrap();
    }

    /// Paths with a space, `&` and a quote.
    fn example() -> (PathBuf, Instance) {
        let home = "/home/ana/It's R&D/.atelier";
        (PathBuf::from(format!("{home}/cli/atelier")), Instance { name: "work".into(), home: home.into(), sessions_dir: "/home/ana/sessions".into() })
    }

    #[test]
    fn a_service_that_is_gone_is_started_once() {
        let temp = Temp::new("watch");
        let (instance, service) = (instance(&temp), Local::default());
        assert_eq!((check(&instance, &service), check(&instance, &service)), (Done::Started, Done::Alive));
        assert_eq!(service.starts.get(), 1);
        assert_eq!(last(&instance.home).unwrap().unwrap().done, Done::Alive);
        let broken = Local { refuses: true, ..Local::default() };
        assert!(matches!(check(&instance, &broken), Done::Failed(why) if why.contains("no room")));
    }

    #[test]
    fn a_stop_on_purpose_and_an_emergency_stop_are_respected() {
        let temp = Temp::new("watch-stop");
        let (instance, service) = (instance(&temp), Local::default());
        canvas_common::stopped::write(&instance, &Default::default()).unwrap();
        assert_eq!(check(&instance, &service), Done::StoppedOnPurpose);
        let stop = crate::works::root(&instance.home).join("STOP");
        std::fs::write(&stop, "").unwrap();
        assert_eq!(check(&instance, &service), Done::Emergency);
        std::fs::remove_file(&stop).unwrap();
        // Something of that name that is no file is a stop too.
        std::fs::create_dir(&stop).unwrap();
        canvas_common::stopped::clear(&instance);
        assert_eq!(check(&instance, &service), Done::Emergency);
        assert_eq!(service.starts.get(), 0);
    }

    #[test]
    fn a_service_that_hangs_is_not_started_again() {
        let temp = Temp::new("watch-hang");
        let (instance, service) = (instance(&temp), Local::default());
        let health = canvas_host::server::health_path(&instance);
        std::fs::create_dir_all(health.parent().unwrap()).unwrap();
        let write = |updated_ms: u64| std::fs::write(&health, serde_json::json!({"pid": std::process::id(), "updated_ms": updated_ms}).to_string()).unwrap();
        write(crate::works::now_ms());
        assert!(matches!(check(&instance, &service), Done::Failed(why) if why.contains(&std::process::id().to_string())));
        assert_eq!(service.starts.get(), 0);
        // The file is older than the process: the number is another program's now.
        write(1);
        assert_eq!(check(&instance, &service), Done::Started);
    }

    #[test]
    fn a_home_without_a_factory_gets_no_start_and_no_file() {
        let temp = Temp::new("watch-none");
        let instance = Instance::new(Some("t".into()), Some(temp.join("home")), Some(temp.join("s"))).unwrap();
        let service = Local::default();
        assert_eq!(check(&instance, &service), Done::NoFactory);
        assert!(!crate::works::root(&instance.home).exists());
        // A list that cannot be read is not an empty one.
        std::fs::create_dir_all(crate::works::root(&instance.home).join("factories.json")).unwrap();
        assert_eq!(check(&instance, &service), Done::Started);
    }

    #[test]
    fn the_entry_exists_only_while_a_factory_is_connected() {
        let temp = Temp::new("watch-entry");
        let (instance, entries) = (instance(&temp), Fake::default());
        assert!(sync(&instance, &entries).unwrap_err().to_string().contains("is not there"), "the program must be at its place first");
        std::fs::create_dir_all(instance.home.join("cli")).unwrap();
        std::fs::write(program(&instance), "").unwrap();
        sync(&instance, &entries).unwrap();
        assert_eq!(entries.tasks.lock().unwrap().keys().collect::<Vec<_>>(), [&name(&instance)]);
        check(&instance, &Local::default());
        sync(&instance, &entries).unwrap();
        assert_eq!(entries.written.load(SeqCst), 1, "the same entry that runs is not written again");
        entries.tasks.lock().unwrap().insert(name(&instance), "other".into());
        sync(&instance, &entries).unwrap();
        assert_eq!(entries.written.load(SeqCst), 2);
        let list = crate::works::root(&instance.home).join("factories.json");
        let text = std::fs::read(&list).unwrap();
        std::fs::remove_file(&list).unwrap();
        std::fs::create_dir(&list).unwrap();
        assert!(sync(&instance, &entries).is_err());
        assert_eq!(entries.tasks.lock().unwrap().len(), 1, "nobody knows, so it stays");
        std::fs::remove_dir(&list).unwrap();
        std::fs::write(&list, text).unwrap();
        connect(&instance, 0);
        sync(&instance, &entries).unwrap();
        assert!(entries.tasks.lock().unwrap().is_empty());
    }

    #[test]
    fn health_says_what_is_wrong_with_the_entry() {
        let temp = Temp::new("watch-health");
        let (instance, entries) = (instance(&temp), Fake::default());
        let now = crate::works::now_ms();
        let health = |at: u64| health(&instance, &entries, at);
        assert_eq!(super::health(&instance, &NoScheduler, now).state, LinkState::Off);
        install(&instance, &NoScheduler).unwrap();
        remove(&instance, &NoScheduler).unwrap();
        assert_eq!(health(now).state, LinkState::Bad);
        entries.register(&name(&instance), "x").unwrap();
        assert_eq!(health(now).state, LinkState::Late, "it has not run yet");
        check(&instance, &Local::default());
        assert_eq!((health(now).state, health(now).note), (LinkState::Ok, String::new()));
        assert_eq!(health(now + 20 * 60_000).state, LinkState::Late);
        check(&instance, &Local { refuses: true, ..Local::default() });
        assert!(health(now).state == LinkState::Bad && health(now).note.contains("no room"));
        entries.broken.store(true, SeqCst);
        assert_eq!(health(now).state, LinkState::Late, "no answer is not \"not installed\"");
        std::fs::write(path(&instance.home), "{").unwrap();
        entries.broken.store(false, SeqCst);
        assert_eq!(health(now).state, LinkState::Late);
    }

    #[test]
    fn a_test_never_gets_the_real_scheduler() {
        assert_eq!(system().name(), NoScheduler.name());
    }

    #[test]
    fn each_data_home_has_its_own_entry() {
        let of = |name: &str, home: PathBuf| super::name(&Instance { name: name.into(), home, sessions_dir: PathBuf::new() });
        let usual = canvas_common::paths::default_home().unwrap();
        assert_eq!((of("default", usual.clone()).as_str(), of("work", usual).as_str()), ("Atelier-Watch", "Atelier-Watch-work"));
        let (a, b) = (of("default", "/a".into()), of("default", "/b".into()));
        assert!(a != b && is_entry(&a) && is_entry("Atelier-Watch") && !is_entry("Atelier-Watcher"), "{a} {b}");
    }

    #[test]
    fn the_definition_for_macos() {
        let (exe, instance) = example();
        let text = definition(&scheduler::launchd::Launchd { dir: PathBuf::new() }, &exe, &instance);
        for part in [
            "<string>/home/ana/It's R&amp;D/.atelier/cli/atelier</string>\n\t\t<string>works-watch</string>\n\t\t<string>--instance</string>\n\t\t<string>work</string>\n\t\t<string>--home</string>\n\t\t<string>/home/ana/It's R&amp;D/.atelier</string>",
            "<key>StartInterval</key>\n\t<integer>300</integer>",
            "<key>RunAtLoad</key>\n\t<true/>",
            // The service lives on when the entry ends.
            "<key>AbandonProcessGroup</key>\n\t<true/>",
            &format!("<string>{}</string>", scheduler::launchd::label(&name(&instance))),
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
    }

    #[test]
    fn the_definition_for_systemd() {
        let (exe, instance) = example();
        let text = definition(&scheduler::systemd::Systemd { dir: PathBuf::new() }, &exe, &instance);
        for part in [
            "ExecStart=\"/home/ana/It's R&D/.atelier/cli/atelier\" \"works-watch\" \"--instance\" \"work\" \"--home\" \"/home/ana/It's R&D/.atelier\"",
            "Type=oneshot\n",
            "KillMode=process\n",
            "OnStartupSec=30\n",
            "OnUnitActiveSec=300\n",
            "WantedBy=timers.target\n",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        assert_eq!(text.matches("[Install]").count(), 1, "only the timer is enabled");
    }

    #[test]
    fn the_definition_for_cron() {
        let (exe, instance) = example();
        let text = definition(&Fake::default(), &exe, &instance);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[1].starts_with("@reboot ") && lines[2].starts_with("*/5 * * * * "));
        assert!(lines[2].contains(r"'/home/ana/It'\''s R&D/.atelier/cli/atelier'") && lines[2].contains(" works-watch "), "{text}");
    }

    #[test]
    fn the_definition_for_windows() {
        let home = PathBuf::from(r"C:\Users\Ana\R&D 100%");
        let instance = Instance { name: "work".into(), home: home.clone(), sessions_dir: r"D:\".into() };
        let exe = PathBuf::from(r"C:\Users\Ana\R&D 100%\cli\atelier.exe");
        let wanted = manifest(&exe, &instance);
        let who = crate::factory::Principal { user_id: r"PC\ana".into(), logon_user: r"PC\ana".into() };
        let xml = crate::factory::task_xml(&wanted, &Defaults::default(), &who, 60);
        for part in ["<LogonTrigger>", "<Interval>PT5M</Interval>", "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>", "<StartWhenAvailable>true</StartWhenAvailable>", "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>", "conhost.exe</Command>", "R&amp;D 100%"] {
            assert!(xml.contains(part), "{part}\n{xml}");
        }
        assert_eq!(wanted.args, r#"--headless "C:\Users\Ana\R&D 100%\cli\atelier.exe" "works-watch" "--instance" "work" "--home" "C:\Users\Ana\R&D 100%" "--sessions-dir" "D:\\""#);
        let read = crate::factory::import_xml(&wanted.name, &xml, 60);
        assert_eq!(crate::factory::drift(&wanted, &Defaults::default(), &read), Vec::<String>::new());
    }
}
