//! The first connection to a service that has just started: from the moment
//! its port stands in its home, a client over loopback TCP is answered at its
//! first try. The other tests of a real service try again until it answers,
//! so they do not see a service that closes that connection.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use canvas_common::paths::Instance;
use canvas_common::protocol::ClientMsg;
use canvas_core::conn::{self, ClientSession, ConnOptions, ConnTarget};

/// Starts a service in a home of its own and connects once; what went wrong,
/// with the service's log.
fn first_connection(name: &str) -> Result<(), String> {
    let root = std::env::temp_dir().join(format!("cc-first-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    let instance = Instance::new(Some(format!("{name}{}", std::process::id())), Some(root.join("home")), Some(root.join("sessions"))).unwrap();
    conn::spawn_service_exe(Path::new(env!("CARGO_BIN_EXE_atelier")), &instance, &[("ATELIER_LISTEN", "127.0.0.1:0")]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while conn::listening_port(&instance).is_none() {
        assert!(Instant::now() < deadline, "the service did not start listening");
        std::thread::sleep(Duration::from_millis(1));
    }
    let options = ConnOptions { name: "first".into(), ..Default::default() };
    let began = Instant::now();
    let opened = conn::open(&ConnTarget::Loopback(instance.clone()), &options, &ClientSession::new());
    let result = opened.as_ref().map(|_| ()).map_err(|error| {
        std::thread::sleep(Duration::from_millis(500));
        let log = std::fs::read_to_string(instance.log_path()).unwrap_or_default();
        format!("{name}, port {:?}, after {:?}: {error:#}\n{log}", conn::listening_port(&instance), began.elapsed())
    });
    drop(opened);
    if let Ok(conn) = conn::try_connect(&instance) {
        let _ = conn.tx.send(ClientMsg::Shutdown);
        std::thread::sleep(Duration::from_millis(800));
    }
    for _ in 0..20 {
        if std::fs::remove_dir_all(&root).is_ok() || !root.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    result
}

/// `rounds` times `at_once` services that start together.
fn first_connections(rounds: usize, at_once: usize) {
    let barrier = Arc::new(std::sync::Barrier::new(at_once));
    let threads: Vec<_> = (0..at_once)
        .map(|i| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let mut failed = Vec::new();
                for round in 0..rounds {
                    barrier.wait();
                    failed.extend(first_connection(&format!("first{round}x{i}x")).err());
                }
                failed
            })
        })
        .collect();
    let failed: Vec<String> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
    assert!(failed.is_empty(), "{} of {} first connections failed:\n{}", failed.len(), rounds * at_once, failed.join("\n"));
}

#[test]
fn a_service_answers_the_first_connection() {
    first_connections(1, 6);
}

/// `cargo test --test first_connection -- --ignored` ([first] in part.yml).
#[test]
#[ignore]
fn services_answer_the_first_connection_two_hundred_times() {
    first_connections(20, 10);
}
