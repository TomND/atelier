//! What goes out: a state and one result comment, only for a source whose
//! switch is on. What is to be sent is on the disk before the first call,
//! and its id, made from the request itself, marks the comment: after a stop
//! at any point the rest is done once. The comment is a fixed sentence;
//! links are in it only when a person approved the exact text.

use std::sync::Mutex;

use canvas_model::works::ask::MAX_ASK_REASON;
use canvas_model::works::sources::{SourceState, TicketState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::contract::{self, Connection, SourceError};
use super::rules::wait_ms;
use super::{Change, Env, Hub, Stop, Took, another_ticket, flush, interval_ms, same_place, with_board};
use crate::service::lock;

/// Links in one comment that a person approves.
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
    /// The lasting id of the ticket that the request uses.
    pub uid: String,
    /// The state both sides had, and the new one.
    pub base: TicketState,
    pub state: TicketState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub step: Step,
    pub failures: u32,
    pub next_ms: u64,
    /// Why the last try failed, in words for the person.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub why: String,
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

/// The comment with web links that a person can approve; `None`: there is no
/// link that fits. Without that the comment is a fixed sentence
/// (`link::End::sentence`): a link can be private although its address looks
/// public.
pub(super) fn linked_comment(links: &[String]) -> Option<String> {
    let mut text = "Done. Result:".to_owned();
    let mut found: Vec<String> = Vec::new();
    for link in links.iter().filter_map(|l| public_link(l)) {
        if found.len() < MAX_LINKS && !found.contains(&link) && text.chars().count() + 1 + link.chars().count() <= MAX_ASK_REASON {
            text = format!("{text} {link}");
            found.push(link);
        }
    }
    (!found.is_empty()).then_some(text)
}

impl Hub {
    /// Plans a state of ours for the source, once (`todo` has it since `since_ms`).
    pub(super) fn plan(&mut self, mut out: Outgoing, todo: &str, since_ms: u64) {
        let mut hash = Sha256::new();
        for part in [self.canvas.as_str(), &out.source, &out.key, todo, &format!("{:?}", out.state), &since_ms.to_string()] {
            hash.update(part);
            hash.update([0]);
        }
        out.id = hash.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
        if let Some(old) = self.outbox.iter_mut().find(|o| o.id == out.id) {
            // It ended in another way before the comment left: that is said.
            old.comment = out.comment;
            return;
        }
        // An older state that did not leave yet is not sent any more.
        self.unplan(&out.source, &out.key);
        self.outbox.push(out);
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
            out.why.clear();
            if matches!(out.step, Step::Refused(_)) {
                out.step = Step::Planned;
            }
        }
    }

    /// Whether the request has another state than the one on its way.
    fn changed_again(&self, out: &Outgoing) -> bool {
        self.boards.get(&out.source).and_then(|h| h.board.links.get(&out.key)).is_some_and(|l| l.ours != out.state)
    }

    fn step(&mut self, id: &str, step: Step) {
        if step == Step::Done {
            if let Some(at) = self.outbox.iter().position(|o| o.id == id) {
                let out = self.outbox.remove(at);
                if let Some(held) = self.boards.get_mut(&out.source)
                    && let Some(link) = held.board.links.get_mut(&out.key)
                    && !link.approved.is_empty()
                {
                    // An approved text is for one comment.
                    link.approved.clear();
                    held.dirty = true;
                }
            }
        } else if let Some(out) = self.outbox.iter_mut().find(|o| o.id == id) {
            (out.step, out.failures, out.next_ms) = (step, 0, 0);
            out.why.clear();
        }
    }

    /// What could not be sent to a source and is tried again, for the person;
    /// empty: nothing.
    pub(super) fn unsent(&self, source: &str) -> String {
        let mut failed = self.outbox.iter().filter(|o| o.source == source && !o.why.is_empty());
        let Some(first) = failed.next() else { return String::new() };
        let more = match failed.count() {
            0 => String::new(),
            n => format!(" (and {n} more)"),
        };
        format!("Ticket {}{more} did not get its result yet: {}. It is tried again.", contract::clean_line(&first.key, 40), first.why.trim_end_matches('.'))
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
        if let SourceError::Changed(why) = &error {
            (stored.state, stored.error) = (SourceState::Failed, contract::clean_line(why, 300));
        }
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
            SourceError::SignIn(why) | SourceError::NoAccess(why) | SourceError::Changed(why) | SourceError::Failed(why) => {
                let out = &mut self.outbox[at];
                out.why = contract::clean_line(&why, 200);
                out.failures = out.failures.saturating_add(1);
                out.next_ms = env.now + wait_ms(out.failures, interval);
            }
        }
    }
}

/// Notes a step, on the disk before anything follows from it.
fn note(hub: &Mutex<Hub>, env: &Env, id: &str, step: Step) -> Result<(), String> {
    lock(hub).step(id, step);
    flush(hub, env.home)
}

/// Notes that a call failed (`wrote`: it was a change, not a look).
fn failed(hub: &Mutex<Hub>, env: &Env, id: &str, error: SourceError, wrote: bool) {
    lock(hub).not_sent(env, id, error, wrote);
    let _ = flush(hub, env.home);
}

/// What a look before a change found.
struct Look {
    theirs: TicketState,
    moved: bool,
    changes: Vec<Change>,
}

/// Why nothing more is to be done now.
enum Halt {
    /// It is over, or not its time: what the look found.
    Rest(Vec<Change>),
    Error { error: SourceError, wrote: bool },
}

impl From<Stop> for Halt {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Gone => Halt::Rest(Vec::new()),
            Stop::Error(error) => Halt::Error { error, wrote: false },
        }
    }
}

/// Reads the ticket before a change of it. The place and the ticket must be
/// the ones that the request uses. `take`: what it says now is kept.
fn look(hub: &Mutex<Hub>, env: &Env, out: &Outgoing, connection: &dyn Connection, take: bool) -> Result<Look, Halt> {
    same_place(hub, env, &out.source, connection, false)?;
    let found = connection.get(&out.key).map_err(Stop::Error)?;
    let (theirs, moved) = (found.state, found.moved_to.is_some());
    if !moved && (out.uid.is_empty() || found.uid != out.uid) {
        return Err(Stop::Error(another_ticket(&out.key)).into());
    }
    let took = if take {
        with_board(hub, env, &out.source, |held| {
            let took = held.board.take(found, true);
            held.dirty |= took.stored;
            took
        })?
    } else {
        Took::default()
    };
    if took.other {
        return Err(Stop::Error(another_ticket(&out.key)).into());
    }
    let (source, key) = (out.source.clone(), out.key.clone());
    let change = if moved { Change::Missing { source, key } } else { Change::Ticket { source, key } };
    Ok(Look { theirs, moved, changes: if took.news { vec![change] } else { Vec::new() } })
}

/// Sends one state: a look, the state, a look, the comment, each change noted
/// before it. The lock is free while a call runs, and the switch is looked at
/// before each change. Answers what a look found.
pub(super) fn send(hub: &Mutex<Hub>, env: &Env, id: &str) -> Vec<Change> {
    match send_steps(hub, env, id) {
        Ok(()) => Vec::new(),
        Err(Halt::Rest(changes)) => changes,
        Err(Halt::Error { error, wrote }) => {
            failed(hub, env, id, error, wrote);
            Vec::new()
        }
    }
}

fn send_steps(hub: &Mutex<Hub>, env: &Env, id: &str) -> Result<(), Halt> {
    let rest = || Halt::Rest(Vec::new());
    // On the disk before the first call.
    flush(hub, env.home).map_err(|_| rest())?;
    let (out, config) = {
        let hub = lock(hub);
        let out = hub.may_send(env, id).cloned().ok_or_else(rest)?;
        let config = hub.source(&out.source).map(|s| s.config.clone()).ok_or_else(rest)?;
        (out, config)
    };
    let connection = (env.connect)(&config).map_err(|why| Halt::Error { error: SourceError::Failed(why), wrote: false })?;
    let late = out.step == Step::StateSent;
    if !late {
        send_state(hub, env, &out, connection.as_ref())?;
    }
    if let Some(comment) = &out.comment {
        // Late: much can have happened since the state was sent. At once: a
        // board may still answer with the old state, which says nothing.
        let found = look(hub, env, &out, connection.as_ref(), late)?;
        if found.moved || (late && found.theirs != out.state) || lock(hub).changed_again(&out) {
            // "Done." is not true any more.
            let _ = note(hub, env, id, Step::Done);
            return Err(Halt::Rest(found.changes));
        }
        lock(hub).may_send(env, id).ok_or_else(rest)?;
        connection.comment(&out.key, comment, id).map_err(|error| Halt::Error { error, wrote: true })?;
    }
    let _ = note(hub, env, id, Step::Done);
    Ok(())
}

/// The look and the state. `Ok`: the state is there, and that is noted.
fn send_state(hub: &Mutex<Hub>, env: &Env, out: &Outgoing, connection: &dyn Connection) -> Result<(), Halt> {
    let rest = || Halt::Rest(Vec::new());
    let found = look(hub, env, out, connection, true)?;
    if found.moved || (found.theirs != out.state && found.theirs != out.base) {
        // They moved first: nothing is written, the person is asked.
        let _ = note(hub, env, &out.id, Step::Done);
        return Err(Halt::Rest(found.changes));
    }
    if found.theirs != out.state {
        if lock(hub).changed_again(out) {
            // The request changed again after a try that failed.
            let _ = note(hub, env, &out.id, Step::Done);
            return Err(rest());
        }
        lock(hub).may_send(env, &out.id).ok_or_else(rest)?;
        note(hub, env, &out.id, Step::Sending).map_err(|_| rest())?;
        lock(hub).may_send(env, &out.id).ok_or_else(rest)?;
        connection.set_state(&out.key, out.state).map_err(|error| Halt::Error { error, wrote: true })?;
    }
    // Our own change is no news.
    with_board(hub, env, &out.source, |held| {
        if let Some(ticket) = held.board.tickets.get_mut(&out.key) {
            held.dirty |= ticket.state != out.state;
            ticket.state = out.state;
        }
    })?;
    // Not noted: the state is looked at again before the comment.
    note(hub, env, &out.id, Step::StateSent).map_err(|_| rest())
}
