//! What goes out: a state and one result comment, only for a source whose
//! switch is on. What is to be sent is on the disk before the first call,
//! and its id, made from the request itself, marks the comment: after a stop
//! at any point the rest is done once.

use std::sync::Mutex;

use canvas_model::works::sources::{SourceState, TicketState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::contract::{self, Connection, SourceError};
use super::rules::wait_ms;
use super::{Change, Env, Hub, interval_ms, with_board};
use crate::service::lock;

/// Links in one comment.
const MAX_LINKS: usize = 5;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Step {
    #[default]
    Planned,
    /// The state is being sent: after a stop here it may have arrived.
    Sending,
    /// The state arrived; the comment may have.
    StateSent,
    Done,
    /// The source does not let this account write (what it said).
    Refused(String),
}

/// One state on its way out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Outgoing {
    /// Also the comment's mark.
    pub id: String,
    pub source: String,
    pub key: String,
    /// The state both sides had, and the new one.
    pub base: TicketState,
    pub state: TicketState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub step: Step,
    pub failures: u32,
    pub next_ms: u64,
}

/// A link that may be told outside: a web page that is not of this computer
/// or its network.
fn public_link(link: &str) -> Option<String> {
    let link = Some(contract::clean_link(link)).filter(|l| !l.is_empty() && l.len() <= 500)?;
    let host = link.split("://").nth(1)?.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once(':').map_or(host, |(name, _)| name).trim_end_matches('.').to_ascii_lowercase();
    let local = ["localhost", "local", "internal", "lan", "home", "corp", "intranet"].iter().any(|end| host == *end || host.ends_with(&format!(".{end}")));
    let address = host.starts_with('[') || host.split('.').next_back().is_some_and(|end| end.bytes().all(|b| b.is_ascii_digit()) || end.starts_with("0x"));
    (host.contains('.') && !local && !address).then_some(link)
}

/// The words of the one comment: the state and the request's web links.
/// Nothing else of the request goes out.
pub(super) fn result_comment(state: TicketState, links: &[String]) -> String {
    let word = if state == TicketState::Declined { "Declined." } else { "Done." };
    let mut found: Vec<String> = Vec::new();
    for link in links.iter().filter_map(|l| public_link(l)) {
        if found.len() < MAX_LINKS && !found.contains(&link) {
            found.push(link);
        }
    }
    if found.is_empty() { word.to_owned() } else { format!("{word} Result: {}", found.join(" ")) }
}

impl Hub {
    /// Plans a state of ours for the source, once.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plan(&mut self, source: &str, key: &str, todo: &str, base: TicketState, state: TicketState, since_ms: u64, links: &[String]) {
        let mut hash = Sha256::new();
        for part in [self.canvas.as_str(), source, key, todo, &format!("{state:?}"), &since_ms.to_string()] {
            hash.update(part);
            hash.update([0]);
        }
        let id: String = hash.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
        if self.outbox.iter().any(|o| o.id == id) {
            return;
        }
        // An older state that did not leave yet is not sent any more.
        self.unplan(source, key);
        let comment = (state != TicketState::Open).then(|| result_comment(state, links));
        self.outbox.push(Outgoing { id, source: source.to_owned(), key: key.to_owned(), base, state, comment, ..Default::default() });
    }

    /// Drops what was not begun, or refused, for a ticket.
    pub(super) fn unplan(&mut self, source: &str, key: &str) {
        self.outbox.retain(|o| o.source != source || o.key != key || matches!(o.step, Step::Sending | Step::StateSent));
    }

    /// Whether this may be sent now; the switch is looked at each time.
    fn may_send(&self, env: &Env, id: &str) -> Option<&Outgoing> {
        let out = self.outbox.iter().find(|o| o.id == id)?;
        let source = self.source(&out.source)?;
        let on = self.canvas == env.canvas && source.config.write_back && source.read_only.is_empty() && self.locked_of(&out.source).is_none();
        (on && matches!(out.step, Step::Planned | Step::Sending | Step::StateSent) && source.limited_ms <= env.now && out.next_ms <= env.now).then_some(out)
    }

    /// What is to be sent now: the oldest of each ticket.
    pub(super) fn to_send(&self, env: &Env) -> Vec<String> {
        let first = |o: &&Outgoing| self.outbox.iter().find(|p| p.source == o.source && p.key == o.key).is_some_and(|p| p.id == o.id);
        self.outbox.iter().filter(first).filter(|o| self.may_send(env, &o.id).is_some()).map(|o| o.id.clone()).collect()
    }

    /// Drops what waits for a source (its switch is off, or it is removed).
    pub(super) fn drop_outgoing(&mut self, source: &str) {
        self.outbox.retain(|o| o.source != source);
    }

    /// The person allowed it again: what was refused is tried again.
    pub(super) fn retry_refused(&mut self, source: &str) {
        for out in self.outbox.iter_mut().filter(|o| o.source == source) {
            (out.failures, out.next_ms) = (0, 0);
            if matches!(out.step, Step::Refused(_)) {
                out.step = Step::Planned;
            }
        }
    }

    /// Notes a step, on the disk before anything follows from it.
    fn note(&mut self, env: &Env, id: &str, step: Step) -> Result<(), String> {
        if step == Step::Done {
            self.outbox.retain(|o| o.id != id);
        } else if let Some(out) = self.outbox.iter_mut().find(|o| o.id == id) {
            (out.step, out.failures, out.next_ms) = (step, 0, 0);
        }
        self.save(env.home)
    }

    /// A call for `id` failed. `wrote`: it was a change, not a look.
    fn not_sent(&mut self, env: &Env, id: &str, error: SourceError, wrote: bool) {
        let Some(at) = self.outbox.iter().position(|o| o.id == id) else { return };
        let (source, key) = (self.outbox[at].source.clone(), self.outbox[at].key.clone());
        if matches!(error, SourceError::Limited { .. } | SourceError::SignIn(_)) && self.outbox[at].step == Step::Sending {
            // It surely did not arrive.
            self.outbox[at].step = Step::Planned;
        }
        let Some(stored) = self.source_mut(&source) else { return };
        let interval = interval_ms(&stored.config);
        match error {
            SourceError::NoAccess(why) if wrote => {
                stored.read_only = if why.is_empty() { "this account may not write there".into() } else { contract::clean_line(&why, 300) };
                (stored.state, stored.error) = (SourceState::ReadOnly, stored.read_only.clone());
                self.outbox[at].step = Step::Refused(why);
            }
            SourceError::Limited { until_ms } => {
                stored.limited_ms = until_ms;
                stored.next_ms = stored.next_ms.max(until_ms);
                self.outbox[at].next_ms = until_ms;
            }
            SourceError::Missing => {
                // The next pass looks whether it is gone.
                self.outbox.remove(at);
                if let Some(held) = self.boards.get_mut(&source) {
                    held.board.doubted.insert(key);
                    held.dirty = true;
                }
            }
            _ => {
                let out = &mut self.outbox[at];
                out.failures = out.failures.saturating_add(1);
                out.next_ms = env.now + wait_ms(out.failures, interval);
            }
        }
        let _ = self.save(env.home);
    }
}

/// Sends one state: a look, the state, the comment, each noted before the
/// next. The lock is free while a call runs, and the switch is looked at
/// before each change. Answers what the look found.
pub(super) fn send(hub: &Mutex<Hub>, env: &Env, id: &str) -> Vec<Change> {
    let (mut out, config) = {
        let mut hub = lock(hub);
        // On the disk before the first call.
        if hub.save(env.home).is_err() {
            return Vec::new();
        }
        let Some(out) = hub.may_send(env, id).cloned() else { return Vec::new() };
        let Some(config) = hub.source(&out.source).map(|s| s.config.clone()) else { return Vec::new() };
        (out, config)
    };
    let connection = match (env.connect)(&config) {
        Ok(connection) => connection,
        Err(why) => {
            lock(hub).not_sent(env, id, SourceError::Failed(why), false);
            return Vec::new();
        }
    };
    if out.step != Step::StateSent {
        match state_first(hub, env, &out, connection.as_ref()) {
            Ok(None) => out.step = Step::StateSent,
            Ok(Some(changes)) => return changes,
            Err((error, wrote)) => {
                lock(hub).not_sent(env, id, error, wrote);
                return Vec::new();
            }
        }
    }
    if let Some(comment) = &out.comment {
        if lock(hub).may_send(env, id).is_none() {
            return Vec::new();
        }
        if let Err(error) = connection.comment(&out.key, comment, id) {
            lock(hub).not_sent(env, id, error, true);
            return Vec::new();
        }
    }
    let _ = lock(hub).note(env, id, Step::Done);
    Vec::new()
}

/// The look and the state. `Ok(None)`: the state is there and noted;
/// `Ok(Some(…))`: nothing more is to be done now.
fn state_first(hub: &Mutex<Hub>, env: &Env, out: &Outgoing, connection: &dyn Connection) -> Result<Option<Vec<Change>>, (SourceError, bool)> {
    let found = connection.get(&out.key).map_err(|e| (e, false))?;
    let (theirs, moved) = (found.state, found.moved_to.is_some());
    let Ok(changed) = with_board(hub, env, &out.source, |board| board.take(found, true)) else { return Ok(Some(Vec::new())) };
    if moved || (theirs != out.state && theirs != out.base) {
        // They moved first: nothing is written, the person is asked.
        let _ = lock(hub).note(env, &out.id, Step::Done);
        let (source, key) = (out.source.clone(), out.key.clone());
        return Ok(Some(if !changed {
            Vec::new()
        } else if moved {
            vec![Change::Missing { source, key }]
        } else {
            vec![Change::Ticket { source, key }]
        }));
    }
    if theirs != out.state {
        {
            let mut hub = lock(hub);
            if hub.boards.get(&out.source).and_then(|h| h.board.links.get(&out.key)).is_some_and(|l| l.ours != out.state) {
                // The request changed again after a try that failed.
                let _ = hub.note(env, &out.id, Step::Done);
                return Ok(Some(Vec::new()));
            }
            if hub.may_send(env, &out.id).is_none() || hub.note(env, &out.id, Step::Sending).is_err() {
                return Ok(Some(Vec::new()));
            }
        }
        connection.set_state(&out.key, out.state).map_err(|e| (e, true))?;
    }
    // Our own change is no news.
    let _ = with_board(hub, env, &out.source, |board| {
        if let Some(ticket) = board.tickets.get_mut(&out.key) {
            ticket.state = out.state;
        }
    });
    // Not noted: the state is looked at again before the comment.
    if lock(hub).note(env, &out.id, Step::StateSent).is_err() { Ok(Some(Vec::new())) } else { Ok(None) }
}
