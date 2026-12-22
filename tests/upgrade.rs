//! A client replaces the service of another build: the old one hears that it
//! has to end, and the client is on the new one. The old service here is this
//! build's program on the endpoint of the build before the rename.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use canvas_common::paths::Instance;
use canvas_common::protocol::{ClientMsg, LaunchKind};
use canvas_core::conn::{self, Conn};
use canvas_core::replace::{self, Replaced};

const PROGRAM: &str = env!("CARGO_BIN_EXE_atelier");

struct Room {
    root: std::path::PathBuf,
    instance: Instance,
}

impl Room {
    /// A home with an old service; `slow`: how long its end takes.
    fn new(slow: Duration) -> Room {
        // This test is a client of the program's build.
        canvas_common::paths::set_build_exe(PROGRAM.into());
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

/// The client is on this build's service, which is the only one, and it was
/// started once.
fn on_the_new_one(room: &Room, replaced: &Replaced) {
    assert!(replaced.kept.is_none() && !replaced.conn.outdated(), "{:?}\n{}", replaced.kept, room.log());
    assert!(!canvas_sys::ipc::is_served(&room.instance.legacy_pipe_name().unwrap()), "the old service ended");
    assert_eq!(room.log().matches("service started, build").count(), 2, "{}", room.log());
}

fn replaced(room: &Room, old: Option<Conn>) -> Replaced {
    replace::replace(&room.instance, old, 0, || conn::connect(&room.instance, true)).unwrap()
}

#[test]
fn a_look_that_fails_does_not_end_the_wait_for_a_slow_service() {
    let room = Room::new(Duration::from_secs(3));
    let mut looks = 0;
    let look = |instance: &Instance| {
        looks += 1;
        if looks <= 2 { Err(anyhow::anyhow!("busy for a moment")) } else { conn::try_connect(instance) }
    };
    // The connection that asked is gone too: only the looks tell.
    let old = room.old();
    old.close();
    let replaced = replace::replace_with(&room.instance, Some(old), 0, Duration::from_secs(30), look, || conn::connect(&room.instance, true)).unwrap();
    on_the_new_one(&room, &replaced);
    assert!(looks > 2);
}

#[test]
fn a_question_that_was_lost_is_asked_again() {
    let room = Room::new(Duration::ZERO);
    drop(room.old());
    // Nobody asked it yet, as after a question that did not arrive.
    on_the_new_one(&room, &replaced(&room, None));
}

#[test]
fn a_service_that_does_not_end_is_named_and_the_next_try_works() {
    let room = Room::new(Duration::from_secs(9));
    let kept = replace::replace_with(&room.instance, Some(room.old()), 0, Duration::from_secs(2), conn::try_connect, || conn::connect(&room.instance, true)).unwrap();
    assert!(kept.conn.outdated() && kept.kept.as_deref().is_some_and(|why| why.contains("did not")), "{:?}", kept.kept);
    assert_eq!(room.log().matches("service started, build").count(), 1, "no second one beside it");
    on_the_new_one(&room, &replaced(&room, Some(kept.conn)));
}

#[test]
fn a_service_with_sessions_that_nobody_agreed_to_stop_stays() {
    let room = Room::new(Duration::ZERO);
    let conn = room.old();
    let (program, args) = if cfg!(windows) { ("cmd.exe", vec!["/k".to_owned()]) } else { ("/bin/sh", vec![]) };
    let kind = LaunchKind::Command { program: program.into(), args };
    conn.tx.send(ClientMsg::Launch { id: "work".into(), kind, cwd: room.root.display().to_string(), cols: 80, rows: 24 }).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while replace::sessions(&conn).unwrap().0 == 0 {
        assert!(Instant::now() < end, "{}", room.log());
        std::thread::sleep(Duration::from_millis(100));
    }
    let connect = || conn::connect(&room.instance, true);
    let kept = replace::replace_with(&room.instance, None, 0, Duration::from_secs(2), conn::try_connect, connect).unwrap();
    assert!(kept.kept.as_deref().is_some_and(|why| why.contains("1 session(s) run there")), "{:?}", kept.kept);
    assert_eq!(replace::sessions(&kept.conn).unwrap().0, 1);
    assert!(!room.log().contains("shutdown requested"), "{}", room.log());
    drop(conn);
    // With a yes for it.
    on_the_new_one(&room, &replace::replace(&room.instance, Some(kept.conn), 1, connect).unwrap());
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
