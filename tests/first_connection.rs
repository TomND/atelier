//! The first connection to a service that has just started: from the moment
//! its port stands in its home, a client over loopback TCP is answered at its
//! first try. The other tests of a real service try again until it answers,
//! so they do not see a service that closes that connection.

use std::path::Path;
use std::time::{Duration, Instant};

use canvas_common::paths::Instance;
use canvas_common::protocol::ClientMsg;
use canvas_core::conn::{self, ClientSession, ConnOptions, ConnTarget};

/// A service in a home of its own, as soon as its port stands there.
fn with_service<T>(name: &str, work: impl FnOnce(&Instance, u16) -> T) -> T {
    let root = std::env::temp_dir().join(format!("cc-first-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    let instance = Instance::new(Some(format!("{name}{}", std::process::id())), Some(root.join("home")), Some(root.join("sessions"))).unwrap();
    conn::spawn_service_exe(Path::new(env!("CARGO_BIN_EXE_atelier")), &instance, &[("ATELIER_LISTEN", "127.0.0.1:0")]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let port = loop {
        if let Some(port) = conn::listening_port(&instance) {
            break port;
        }
        assert!(Instant::now() < deadline, "the service did not start listening");
        std::thread::sleep(Duration::from_millis(1));
    };
    let result = work(&instance, port);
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

/// Connects once; what went wrong, with the service's log.
fn first_connection(name: &str) -> Result<(), String> {
    with_service(name, |instance, port| {
        let options = ConnOptions { name: "first".into(), ..Default::default() };
        let began = Instant::now();
        conn::open(&ConnTarget::Loopback(instance.clone()), &options, &ClientSession::new()).map(drop).map_err(|error| {
            std::thread::sleep(Duration::from_millis(500));
            let log = std::fs::read_to_string(instance.log_path()).unwrap_or_default();
            format!("{name}, port {port}, after {:?}: {error:#}\n{log}", began.elapsed())
        })
    })
}

/// What the client says when the service refused it, and when the service
/// closed without a reason. A stranger that says nothing learns nothing.
#[test]
fn a_refusal_and_a_closed_connection_are_told_apart() {
    use std::io::Read;
    with_service("reasons", |instance, port| {
        let addr = format!("127.0.0.1:{port}");
        let open = |addr: String| conn::open(&ConnTarget::Tcp { addr, remote_id: Some("stranger".into()), secret: vec![1; 32] }, &ConnOptions::default(), &ClientSession::new()).err().expect("no connection");
        let refused = format!("{:#}", open(addr.clone()));
        assert!(refused.contains("refused this client") && !refused.contains("busy"), "{refused}");
        // Silent for longer than the service waits: closed, and not one byte.
        let mut silent = std::net::TcpStream::connect(&addr).unwrap();
        silent.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut heard = Vec::new();
        silent.read_to_end(&mut heard).unwrap();
        assert!(heard.is_empty(), "{heard:?}");
        // The service closes first and logs why after it.
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let log = std::fs::read_to_string(instance.log_path()).unwrap();
            if log.contains("did not finish in time") {
                break;
            }
            assert!(Instant::now() < end, "the owner of the service does not see why:\n{log}");
            std::thread::sleep(Duration::from_millis(50));
        }
        // The client's words for such an end: true whatever the reason was.
        let closing = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = closing.local_addr().unwrap().to_string();
        std::thread::spawn(move || drop(closing.accept()));
        let closed = format!("{:#}", open(addr));
        assert!(closed.contains("closed before the service answered") && closed.contains("busy") && !closed.contains("credential") && !closed.contains("unknown"), "{closed}");
    });
}

/// Services that start together, each in a home of its own. Only the first
/// connection of a process can fail this way, so [first] in part.yml starts
/// this program many times, with nothing of it in the system's file cache.
#[test]
fn a_service_answers_the_first_connection() {
    let threads: Vec<_> = (0..6).map(|i| std::thread::spawn(move || first_connection(&format!("first{i}x")).err())).collect();
    let failed: Vec<String> = threads.into_iter().filter_map(|t| t.join().unwrap()).collect();
    assert!(failed.is_empty(), "{} of 6 first connections failed:\n{}", failed.len(), failed.join("\n"));
}
