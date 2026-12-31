//! A service gives a TCP client five seconds to say who it is. The first
//! connection of a process needs the hash of its program for that, which takes
//! seconds for a large program on a busy or cold disk: it is known before the
//! client connects. (A program of its own: the hash is made once a process.)

use canvas_common::paths;
use canvas_core::conn::{self, ClientSession, ConnOptions, ConnTarget};

#[test]
fn a_client_knows_its_build_before_it_connects() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    assert!(!paths::build_known(), "nothing asked for it yet");
    let service = std::thread::spawn(move || {
        let accepted = listener.accept().unwrap();
        let known = paths::build_known();
        drop(accepted);
        known
    });
    let opened = conn::open(&ConnTarget::Tcp { addr, remote_id: None, secret: vec![1; 32] }, &ConnOptions::default(), &ClientSession::new());
    assert!(opened.is_err(), "nothing answers there");
    assert!(service.join().unwrap(), "the service waits while the client reads its own program");
}
