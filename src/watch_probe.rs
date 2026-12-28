//! `atelier selftest watch`: the watch entry of the factories on the real
//! scheduler of this machine (Task Scheduler, launchd, systemd or cron), with
//! a throw-away data home and a name of its own: the entry starts a service,
//! the service outlives the entry, a service that was killed comes back, and
//! a stop on purpose and the emergency stop hold. The entry and the service
//! are removed at the end, also on failure.
//!
//! It runs only on a GitHub machine: it writes in the schedule of the user.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use canvas_agents::scheduler::{self, Scheduler};
use canvas_agents::works::watch::{self, Done};
use canvas_agents::works::{self, Registration};
use canvas_common::paths::Instance;
use canvas_core::conn;

/// The service of an instance over its local endpoint.
pub struct Local<'a>(pub &'a Instance);

impl watch::Service for Local<'_> {
    fn answers(&self) -> bool {
        conn::try_connect(self.0).is_ok()
    }

    fn start(&self) -> Result<(), String> {
        conn::spawn_service(self.0).map_err(|e| format!("{e:#}"))?;
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(300));
            if self.answers() {
                return Ok(());
            }
        }
        Err(format!("it did not answer within 30 s; see {}", self.0.log_path().display()))
    }
}

struct Probe {
    root: PathBuf,
    instance: Instance,
    scheduler: &'static dyn Scheduler,
}

pub fn run() -> Result<()> {
    anyhow::ensure!(std::env::var("GITHUB_ACTIONS").is_ok_and(|v| v == "true"), "this self-test writes in the schedule of the user: it runs only on a GitHub machine");
    let root = std::env::temp_dir().join(format!("atelier watch {}", std::process::id()));
    let instance = Instance::new(Some("watchprobe".into()), Some(root.join("home")), Some(root.join("sessions")))?;
    let probe = Probe { root, instance, scheduler: scheduler::get() };
    println!("Atelier watch entry on {} ({})", probe.scheduler.name(), watch::name(&probe.instance));
    let result = probe.scenario();
    let removed = watch::remove(&probe.instance, probe.scheduler);
    let _ = probe.stop();
    if let Err(e) = &result {
        eprintln!("failed: {e:#}\nlast check: {:?}\nentry:\n{}", watch::last(&probe.instance.home), probe.definition().unwrap_or_default());
        eprintln!("log:\n{}", std::fs::read_to_string(probe.instance.log_path()).unwrap_or_default());
    }
    result.and(removed)?;
    anyhow::ensure!(probe.scheduler.definition(&watch::name(&probe.instance))?.is_none(), "the entry is removed");
    let _ = std::fs::remove_dir_all(&probe.root);
    println!("PASS");
    Ok(())
}

impl Probe {
    fn definition(&self) -> Option<String> {
        self.scheduler.definition(&watch::name(&self.instance)).ok().flatten()
    }

    fn pid(&self) -> Option<u32> {
        let conn = conn::try_connect(&self.instance).ok()?;
        crate::service_install::stats_and_terminals(&conn).ok().map(|(stats, _)| stats.pid)
    }

    fn until<T>(&self, what: &str, mut found: impl FnMut() -> Option<T>) -> Result<T> {
        let end = Instant::now() + Duration::from_secs(90);
        while Instant::now() < end {
            if let Some(found) = found() {
                return Ok(found);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        bail!("timed out: {what}")
    }

    /// Runs the entry through the scheduler and waits for its check. The
    /// scheduler also runs it at its own time (every 5 minutes): a check that
    /// was made before this call says nothing, also when its file comes later.
    fn entry(&self) -> Result<Done> {
        let asked = canvas_common::paths::now_ms();
        self.scheduler.run(&watch::name(&self.instance))?;
        self.until("a check of the entry", || watch::last(&self.instance.home).ok().flatten().filter(|last| last.at_ms >= asked)).map(|last| last.done)
    }

    fn stop(&self) -> Result<()> {
        let Some(pid) = self.pid() else { return Ok(()) };
        // Open until the end: a close can be faster than the message (Windows).
        let conn = conn::try_connect(&self.instance)?;
        conn.tx.send(crate::protocol::ClientMsg::Shutdown)?;
        self.until("the end of the service", || (!canvas_sys::process::alive(pid)).then_some(()))
    }

    fn scenario(&self) -> Result<()> {
        let (home, scheduler) = (&self.instance.home, self.scheduler);
        let folder = self.root.join("paint app");
        std::fs::create_dir_all(&folder)?;
        works::set_connected(home, &[Registration { key: "paint-app-1".into(), folder: folder.display().to_string(), name: "Paint app".into(), ..Registration::default() }])?;
        let owner = || -> Option<works::lock::Owner> {
            let bytes = std::fs::read(works::dir(home, "paint-app-1").join("engine.owner.json")).ok()?;
            serde_json::from_slice(&bytes).ok()
        };
        canvas_agents::cli::install_cli(home)?;

        println!("  · the entry is installed, and starts a service that outlives it");
        watch::sync(&self.instance, scheduler)?;
        let health = watch::health(&self.instance, scheduler, canvas_common::paths::now_ms());
        anyhow::ensure!(health.state != canvas_model::works::LinkState::Bad && health.state != canvas_model::works::LinkState::Off, "{health:?}");
        // launchd and systemd run it at once; the others at their time.
        if matches!(scheduler.name(), "Task Scheduler" | "cron") {
            scheduler.run(&watch::name(&self.instance))?;
        }
        let first = self.until("the service", || self.pid())?;
        self.until("the first check", || watch::last(home).ok().flatten())?;
        std::thread::sleep(Duration::from_secs(5));
        anyhow::ensure!(self.pid() == Some(first), "the service ended with the entry that started it");
        let entry = self.definition().context("the entry is installed")?;
        watch::sync(&self.instance, scheduler)?;
        anyhow::ensure!(self.definition().as_deref() == Some(entry.as_str()), "the same entry is not written again");
        anyhow::ensure!(self.entry()? == Done::Alive && self.pid() == Some(first), "a service that answers is left alone");
        let engine = self.until("the first factory engine", owner)?;

        println!("  · a service that was killed comes back");
        let identity = canvas_sys::process::identity(first).context("the service runs")?;
        anyhow::ensure!(canvas_sys::process::kill_if(first, &identity), "the probe's own service is killed");
        self.until("the end of the service", || (!canvas_sys::process::is(first, &identity)).then_some(()))?;
        let started = self.entry()?;
        println!("first check after kill: {started:?}, answering pid: {:?}", self.pid());
        anyhow::ensure!(matches!(started, Done::Started | Done::Alive));
        let done = watch::check(&self.instance, &Local(&self.instance));
        anyhow::ensure!(done == Done::Alive);
        let done = watch::last(home)?.context("second check recorded")?.done;
        // The five-minute trigger can race our manual run. Only the last check
        // survives: Alive can follow Started before we read it. Require a new
        // answering process and a new owner of the factory lock in either case.
        anyhow::ensure!(matches!(done, Done::Started | Done::Alive), "{done:?}");
        let second = self.until("the service", || self.pid())?;
        anyhow::ensure!(second != first);
        self.until("the replacement factory engine", || owner().filter(|next| next.id != engine.id))?;
        println!("    {first} replaced by {second}, latest check: {done:?}");

        println!("  · a stop on purpose and the emergency stop hold");
        self.stop()?;
        let done = self.entry()?;
        anyhow::ensure!(done == Done::StoppedOnPurpose, "{done:?}");
        canvas_common::stopped::clear(&self.instance);
        std::fs::write(works::root(home).join(works::STOP), "")?;
        let done = self.entry()?;
        anyhow::ensure!(done == Done::Emergency && self.pid().is_none(), "{done:?}");

        println!("  · the entry goes with the last factory");
        works::set_connected(home, &[])?;
        watch::sync(&self.instance, scheduler)?;
        anyhow::ensure!(self.definition().is_none(), "removed");
        Ok(())
    }
}
