//! Replacing the local service of another build: the old one is asked to end
//! until it did, and the client gets a connection to this build's service, or
//! one to the old service with the reason why it is still that one.
//!
//! The connection that asks stays open until the service closes it. A client
//! that asks and goes at once is often not heard: whatever the service sends
//! at that moment ends the connection, and the question goes with it. And a
//! connection that fails says nothing about the service: only an endpoint that
//! nobody serves is free ([`conn::service_answers`]).

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use crossbeam_channel::RecvTimeoutError;

use crate::conn::{self, Conn};
use crate::paths::Instance;
use crate::protocol::{ClientMsg, ServiceMsg};

/// How long an old service may take to end (its agents get 11 s to leave).
const PATIENCE: Duration = Duration::from_secs(30);
/// Between two looks.
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// The client's new connection.
pub struct Replaced {
    pub conn: Conn,
    /// It is still the old service, and why.
    pub kept: Option<String>,
}

impl Replaced {
    /// What the window says when the old service stayed.
    pub fn notice(why: &str) -> String {
        format!("The terminal service is still the older one: {why}. Click ⟳ Update service in the toolbar to try again.")
    }
}

/// Asks the service how many sessions it runs (and which).
pub fn sessions(conn: &Conn) -> Result<(u32, Vec<String>)> {
    conn.tx.send(ClientMsg::Stats).context("the service connection closed")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut running: Vec<String> = Vec::new();
    while Instant::now() < deadline {
        match conn.rx.recv_timeout(Duration::from_millis(200)) {
            Ok(ServiceMsg::Stats(stats)) => return Ok((stats.alive, running)),
            Ok(ServiceMsg::Terminals(infos)) => {
                for info in infos {
                    running.retain(|id| *id != info.id);
                    if info.alive {
                        running.push(info.id);
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
    }
    bail!("the running terminal service did not answer")
}

/// Asks the service behind `conn` to end, and reads until the connection
/// ended with it or `hold` is over (then the service has heard it too: it had
/// time). `restart`: it is no stop on purpose.
pub fn ask_to_end(conn: &Conn, restart: bool, hold: Duration) -> Result<bool> {
    if restart {
        conn::shutdown_for_restart(&conn.tx)?;
    } else {
        conn.tx.send(ClientMsg::Shutdown).context("the service connection closed")?;
    }
    let deadline = Instant::now() + hold;
    while Instant::now() < deadline {
        if matches!(conn.rx.recv_timeout(LOOK_EVERY), Err(RecvTimeoutError::Disconnected)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Replaces the service of `instance`. `old`: a connection to it that this
/// client lets go. `alive`: how many sessions may stop with it; a service that
/// runs more by then is left alone. `open` connects the client, and starts
/// this build's service when none runs.
pub fn replace(instance: &Instance, old: Option<Conn>, alive: u32, open: impl FnMut() -> Result<Conn>) -> Result<Replaced> {
    replace_with(instance, old, alive, PATIENCE, conn::try_connect, open)
}

/// [`replace`] with its patience and its way to look at the service (tests).
#[doc(hidden)]
pub fn replace_with(instance: &Instance, old: Option<Conn>, alive: u32, patience: Duration, mut look: impl FnMut(&Instance) -> Result<Conn>, mut open: impl FnMut() -> Result<Conn>) -> Result<Replaced> {
    let deadline = Instant::now() + patience;
    let mut held = old.filter(|conn| conn::shutdown_for_restart(&conn.tx).is_ok());
    let why = loop {
        if let Err(why) = ended(instance, &mut held, alive, deadline, &mut look) {
            break why;
        }
        match open() {
            Ok(conn) if !foreign(&conn) => return Ok(Replaced { conn, kept: None }),
            // It was not the end yet, or a window of the older build was first.
            Ok(_) if Instant::now() >= deadline => break "an older window started it again (close the windows of the older build)".to_owned(),
            Ok(conn) => drop(conn),
            Err(error) if Instant::now() >= deadline || conn::is_final(&error) => return Err(error),
            Err(_) => std::thread::sleep(LOOK_EVERY),
        }
    };
    drop(held);
    let conn = open()?;
    let kept = foreign(&conn).then_some(why);
    Ok(Replaced { conn, kept })
}

/// A service that this client replaces.
fn foreign(conn: &Conn) -> bool {
    conn.outdated() || conn.protocol_mismatch
}

/// Waits until no service of another build runs, and asks each one that it
/// finds to end. `held`: the connection that asked. The error is the reason why
/// it still runs.
fn ended(instance: &Instance, held: &mut Option<Conn>, alive: u32, deadline: Instant, look: &mut impl FnMut(&Instance) -> Result<Conn>) -> Result<(), String> {
    let mut why = "it was asked to end and did not".to_owned();
    loop {
        if let Some(conn) = held {
            // Whatever it still says is read: the connection ends with the service.
            if matches!(conn.rx.recv_timeout(LOOK_EVERY), Err(RecvTimeoutError::Disconnected)) {
                *held = None;
            }
        } else if !conn::service_answers(instance) {
            return Ok(());
        } else {
            match look(instance) {
                Ok(conn) if !foreign(&conn) => return Ok(()),
                Ok(conn) => match sessions(&conn) {
                    // Nobody agreed to stop these. One that is ending already ends without a question.
                    Ok((now, _)) if now > alive => {
                        why = format!("{now} session(s) run there by now");
                        std::thread::sleep(LOOK_EVERY * 5);
                    }
                    Ok(_) if conn::shutdown_for_restart(&conn.tx).is_ok() => *held = Some(conn),
                    _ => {}
                },
                Err(_) => std::thread::sleep(LOOK_EVERY),
            }
        }
        if Instant::now() >= deadline {
            return Err(why);
        }
    }
}
