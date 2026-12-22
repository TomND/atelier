//! A client replaces the service of another build: the old one hears that it
//! has to end, and the client is on the new one. The old service here is this
//! build's program on the endpoint of the build before the rename.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use canvas_common::paths::Instance;
use canvas_common::protocol::ClientMsg;
use canvas_core::conn::{self, Conn};

const PROGRAM: &str = env!("CARGO_BIN_EXE_atelier");

struct Room {
    root: std::path::PathBuf,
    instance: Instance,
}

impl Room {
    /// A home with an old service; `slow`: how long its end takes.
    fn new(slow: Duration) -> Room {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let root = std::env::temp_dir().join(format!("cc-up-{}", &id[..8]));
        std::fs::create_dir_all(root.join("sessions")).unwrap();
        // Off Windows the old socket folder is used only when the home's own is too long for a socket.
        let home = root.join(if cfg!(windows) { "home".to_owned() } else { "x".repeat(90) });
        let instance = Instance::new(Some(format!("up{}", &id[..8])), Some(home), Some(root.join("sessions"))).unwrap();
        let ms = slow.as_millis().to_string();
        conn::spawn_service_exe(Path::new(PROGRAM), &instance, &[("ATELIER_SELFTEST", "1"), ("ATELIER_TEST_LEGACY_ENDPOINT", "1"), ("ATELIER_TEST_SLOW_STOP_MS", &ms)]).unwrap();
        Room { root, instance }
    }

    fn old(&self) -> Conn {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            match conn::try_connect(&self.instance) {
                Ok(conn) => {
                    assert!(conn.legacy && conn.outdated());
                    return conn;
                }
                Err(why) => assert!(Instant::now() < end, "the old service did not answer: {why:#}"),
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.instance.log_path()).unwrap_or_default()
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        while conn::service_answers(&self.instance) && Instant::now() < end {
            if let Ok(conn) = conn::try_connect(&self.instance) {
                let _ = conn.tx.send(ClientMsg::Shutdown);
                while Instant::now() < end && !matches!(conn.rx.recv_timeout(Duration::from_millis(200)), Err(e) if e.is_disconnected()) {}
            }
        }
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// All processors have work while this lives.
struct Busy(Arc<AtomicBool>);

impl Busy {
    fn new() -> Busy {
        let on = Arc::new(AtomicBool::new(true));
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) * 3 {
            let on = on.clone();
            std::thread::spawn(move || while on.load(Ordering::Relaxed) { std::hint::spin_loop() });
        }
        Busy(on)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// How the clients did it until 2026-12-22: they ask, let the connection go
/// at once, and take the first connection that fails for the end of the
/// service. `fails`: the first look fails for a moment.
fn as_before(instance: &Instance, conn: Conn, fails: bool) -> Conn {
    conn::shutdown_for_restart(&conn.tx).unwrap();
    drop(conn);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !fails && Instant::now() < deadline && conn::try_connect(instance).is_ok() {
        std::thread::sleep(Duration::from_millis(300));
    }
    conn::connect(instance, true).unwrap()
}

/// Whether a service whose client asks and goes at once hears the question.
fn hears(chat: usize) -> bool {
    let room = Room::new(Duration::ZERO);
    let conn = room.old();
    // The service has something to say at that moment, as to each new client.
    for _ in 0..chat {
        conn.tx.send(ClientMsg::Stats).unwrap();
    }
    conn::shutdown_for_restart(&conn.tx).unwrap();
    drop(conn);
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if room.log().contains("shutdown requested") {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Counts for the report ([upgrade] in part.yml).
#[test]
#[ignore = "a measurement: only [upgrade] in part.yml runs it"]
fn how_often_a_client_that_goes_at_once_is_not_heard() {
    const TIMES: usize = 40;
    for (busy, chat) in [(false, 0), (false, 200), (true, 0), (true, 200)] {
        let _busy = busy.then(Busy::new);
        let lost = (0..TIMES).filter(|_| !hears(chat)).count();
        println!("busy computer {busy}, {chat} answers on their way: {lost} of {TIMES} were not heard");
    }
}

/// The other suspicion: one look that fails while the old service still ends.
#[test]
#[ignore = "a measurement: only [upgrade] in part.yml runs it"]
fn a_look_that_fails_once_as_before() {
    let room = Room::new(Duration::from_secs(4));
    let conn = as_before(&room.instance, room.old(), true);
    println!("a look failed while the old service ended: the client is on the old service: {}", conn.outdated());
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end && !matches!(conn.rx.recv_timeout(Duration::from_millis(200)), Err(e) if e.is_disconnected()) {}
    println!("that connection ended by itself: {} (then a window connects again, and starts the new service)", Instant::now() < end);
}
