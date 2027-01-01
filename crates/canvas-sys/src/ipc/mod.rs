//! Local IPC between the service and its clients on this machine (and the
//! GUI's test hooks): owner-only named pipes on Windows, Unix domain sockets
//! on macOS and Linux (MAC-LINUX-PLAN D4). The endpoint name is
//! `Instance::pipe_name()`: a pipe name on Windows, a socket path elsewhere.
//!
//! The same shape on every OS: `PipeServer::bind` fails with `AlreadyExists`
//! while another process serves the name; a connection splits into a reader,
//! a writer and a closer that wakes a blocked reader.

/// The endpoint for a per-process local name (the GUI's test hooks):
/// `\\.\pipe\NAME` on Windows, `<runtime or temp>/atelier-<user>/NAME.sock`
/// elsewhere (a 0700 folder of this user; `/tmp` when the temporary folder's
/// path is too long for a socket address).
pub fn local_name(name: &str) -> String {
    #[cfg(windows)]
    return format!(r"\\.\pipe\{name}");
    #[cfg(not(windows))]
    canvas_common::paths::short_socket_path(&format!("{name}.sock"))
}

/// Whether `name` is a local endpoint [`local_name`] made.
pub fn is_local_name(name: &str) -> bool {
    name.starts_with(r"\\.\pipe\") || name.starts_with('/')
}

#[cfg(windows)]
pub use canvas_common::pipe::{Pipe, PipeCloser, PipeReader, PipeServer, PipeWriter, connect, is_there};

/// Whether a server holds the endpoint `name`, also one too busy to take a
/// connection now (a pipe whose instances are all connected; a socket whose
/// server holds its lock): only a missing endpoint, or a socket nobody
/// serves, is free. For "never two services" checks, where a connection that
/// fails for a moment must not count as no server.
#[cfg(windows)]
pub use canvas_common::pipe::is_there as is_served;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;
/// Whether a server has the endpoint, without a connection to it.
#[cfg(unix)]
pub use unix::is_served as is_there;

#[cfg(all(test, windows))]
#[test]
fn service_probes_leave_the_first_pipe_available_to_the_real_client() {
    use std::io::{Read, Write};
    use std::time::Duration;
    let name = local_name(&format!("atelier-probe-{}", std::process::id()));
    let mut server = PipeServer::bind(&name).unwrap();
    for _ in 0..3 { assert!(is_served(&name)); }
    let (_reader, mut writer, _closer) = connect(&name, Duration::ZERO).expect("probe consumed the pending pipe").split().unwrap();
    assert!(is_served(&name), "a busy pipe still belongs to the service");
    let (mut reader, _writer, _closer) = server.accept().unwrap().split().unwrap();
    writer.write_all(b"ok").unwrap();
    let mut got = [0; 2];
    reader.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"ok");
}
