//! Who is at the other end of a window's connection. It guards against
//! mistakes and is no wall: a program that leaves the process tree of its
//! terminal, or that reads the files of this user, still looks like a window.

use std::sync::atomic::Ordering;

use canvas_host::server::Client;
use canvas_model::todos::Actor;

use super::{Shared, lock};
use crate::works::helpers;
use crate::works::host::Via;

/// Programs of agents, for one that somebody started in a plain terminal.
const AGENTS: [&str; 3] = ["claude", "copilot", "opencode"];

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Who {
    /// A process of this computer that is in no run and under no agent.
    Window(u32),
    /// A device that a person paired; its name.
    Device(String),
    /// A process of the run or of the agent's terminal with this name.
    Run(String, u32),
    Session(String, u32),
    /// Over TCP with the common token, or the system does not name the process.
    Unknown,
}

/// Whether nobody can say which program it is ([`Who::Unknown`]).
pub(super) fn nameless(client: &Client) -> bool {
    client.remote_id.is_none() && client.peer_pid.is_none()
}

pub(super) fn of(shared: &Shared, client: &Client) -> Who {
    if let Some(id) = &client.remote_id {
        // It has a secret of its own, so it is that device also when its name cannot be read.
        let name = shared.remote.list().ok().and_then(|all| all.into_iter().find(|c| c.id == *id)).map(|c| c.name).filter(|name| !name.is_empty());
        return Who::Device(name.unwrap_or_else(|| id.clone()));
    }
    let Some(pid) = client.peer_pid else { return Who::Unknown };
    if let Some(run) = helpers::run_of(&shared.instance.home, pid) {
        return Who::Run(run, pid);
    }
    // The number of one that ended can belong to another program now.
    let terms: Vec<(String, u32)> = lock(&shared.terms).values().filter(|t| t.pid != 0 && t.alive.load(Ordering::Acquire)).map(|t| (t.id.clone(), t.pid)).collect();
    if terms.is_empty() {
        return Who::Window(pid);
    }
    let agents: Vec<String> = lock(&shared.agent_terms).keys().cloned().collect();
    session_of(&helpers::above(pid), &terms, &agents).map_or(Who::Window(pid), |id| Who::Session(id, pid))
}

/// The terminal whose agent is above a process. `chain`: the process and those
/// above it. In a plain terminal a person can type, so there only what an
/// agent program started counts.
fn session_of(chain: &[(u32, String)], terms: &[(String, u32)], agents: &[String]) -> Option<String> {
    let (at, id) = chain.iter().enumerate().find_map(|(at, (pid, _))| terms.iter().find(|(_, root)| root == pid).map(|(id, _)| (at, id)))?;
    let is_agent = |name: &str| AGENTS.contains(&name.to_lowercase().trim_end_matches(".exe"));
    (agents.contains(id) || chain[..=at].iter().any(|(_, name)| is_agent(name))).then(|| id.clone())
}

impl Who {
    pub fn is_agent(&self) -> bool {
        matches!(self, Who::Run(..) | Who::Session(..))
    }

    /// A window, or a device that a person paired: what is done there is the
    /// person's. All else is a program.
    pub fn is_person(&self) -> bool {
        matches!(self, Who::Window(_) | Who::Device(_))
    }

    /// How the factories see it, and who did it.
    pub fn sender(&self) -> (Via, Actor) {
        match self {
            Who::Window(_) | Who::Device(_) => (Via::Window, Actor::human()),
            Who::Unknown => (Via::Network, Actor::bot("a connection without a name")),
            Who::Run(id, _) | Who::Session(id, _) => (Via::Agent(id.clone()), Actor::agent(id, "")),
        }
    }

    /// For the log.
    pub fn words(&self) -> String {
        let process = |pid: &u32| format!("the process {pid} ({})", helpers::name_of(*pid));
        match self {
            Who::Window(pid) => process(pid),
            Who::Device(name) => format!("the paired device {name:?}"),
            Who::Run(run, pid) => format!("{} of the run {run}", process(pid)),
            Who::Session(id, pid) => format!("{} under the agent in the terminal {id:?}", process(pid)),
            Who::Unknown => "a connection that does not say which program it is".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_under_an_agent_is_no_person() {
        let chain = |names: &[(u32, &str)]| names.iter().map(|(pid, name)| (*pid, (*name).to_owned())).collect::<Vec<_>>();
        let terms = [("box".to_owned(), 10), ("shell".to_owned(), 20)];
        let of = |names: &[(u32, &str)]| session_of(&chain(names), &terms, &["box".into()]);
        // Whatever program the terminal of an agent shows.
        assert_eq!(of(&[(12, "atelier.exe"), (11, "bash.exe"), (10, "node.exe"), (1, "atelier.exe")]), Some("box".into()));
        // A person types in a plain terminal, until an agent is in between.
        assert_eq!(of(&[(22, "atelier"), (20, "bash"), (1, "atelier")]), None);
        assert_eq!(of(&[(23, "atelier"), (22, "sh"), (21, "Claude.exe"), (20, "bash")]), Some("shell".into()));
        // Atelier itself can be started from an agent program elsewhere.
        assert_eq!(of(&[(31, "atelier"), (30, "claude")]), None);
        assert_eq!(of(&[(20, "bash"), (5, "atelier"), (4, "claude")]), None, "what is above the terminal does not count");
    }

    #[test]
    fn only_a_window_and_a_paired_device_are_the_person() {
        assert_eq!(Who::Window(1).sender().0, Via::Window);
        assert_eq!(Who::Device("phone".into()).sender().0, Via::Window);
        let (via, nobody) = Who::Unknown.sender();
        assert!(via == Via::Network && !nobody.is_person());
        assert_eq!(Who::Session("box".into(), 1).sender(), (Via::Agent("box".into()), Actor::agent("box", "")));
        let person = [Who::Window(1), Who::Device("phone".into()), Who::Unknown, Who::Run("r1".into(), 1), Who::Session("box".into(), 1)].map(|who| who.is_person());
        assert_eq!(person, [true, true, false, false, false]);
        assert!(Who::Device("phone".into()).words().contains("\"phone\"") && Who::Run("r1".into(), 1).is_agent());
    }
}
