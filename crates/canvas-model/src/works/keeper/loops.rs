//! Loops: is one late, what did it bring, and how free is it (design §8).

use crate::works::{LoopKind, LoopRecord, LoopResult, LoopState, LoopWord, MAX_LOOP_NUMBERS, MAX_LOOP_RESULTS};

use super::when::since;
use super::{DAY, MIN};

/// A maker that brought nothing so often, over so long, is asked about.
const KEEP_IT_TIMES: u32 = 50;
const KEEP_IT_MS: u64 = 14 * DAY;

/// How late is still on time: what the file says, else a quarter of the
/// interval and at least 10 minutes.
pub fn grace(every_ms: u64, given: Option<u64>) -> u64 {
    given.unwrap_or((every_ms / 4).max(10 * MIN))
}

/// What a loop's state depends on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timing {
    pub paused: bool,
    /// It runs on an event: never late.
    pub event: bool,
    pub interval_ms: Option<u64>,
    pub grace_ms: u64,
    pub due_ms: Option<u64>,
    pub last_ms: Option<u64>,
    pub last_failed: bool,
}

pub fn state(t: &Timing, now_ms: u64) -> LoopState {
    let fine = if t.last_ms.is_some() { LoopState::OnTime } else { LoopState::New };
    match t.due_ms {
        _ if t.paused => LoopState::Paused,
        _ if t.last_failed => LoopState::Failed,
        Some(due) if !t.event && now_ms > due => {
            if now_ms - due > t.grace_ms { LoopState::Missed } else { LoopState::Late }
        }
        _ => fine,
    }
}

/// Keeps a result, with the limits of the history. `result.at_ms` is its start.
pub fn record(rec: &mut LoopRecord, result: LoopResult) {
    match result.word {
        LoopWord::Nothing => {
            rec.nothing_in_a_row = rec.nothing_in_a_row.saturating_add(1);
            rec.nothing_since_ms.get_or_insert(result.at_ms);
        }
        // A failed run says nothing about whether the loop is worth it.
        LoopWord::Failed | LoopWord::Unknown => {}
        LoopWord::Found => {
            rec.nothing_in_a_row = 0;
            rec.nothing_since_ms = None;
            rec.keep_asked = false;
        }
    }
    if let Some(number) = result.number.filter(|n| n.is_finite()) {
        rec.numbers.push((result.at_ms, number));
        let over = rec.numbers.len().saturating_sub(MAX_LOOP_NUMBERS);
        rec.numbers.drain(..over);
    }
    rec.last_ms = Some(result.at_ms);
    rec.results.push(result);
    let over = rec.results.len().saturating_sub(MAX_LOOP_RESULTS);
    rec.results.drain(..over);
}

/// Whether to ask "Keep it?" now (once; the caller sets `keep_asked`).
pub fn keep_it(rec: &LoopRecord, kind: LoopKind, now_ms: u64) -> bool {
    kind == LoopKind::Maker && !rec.keep_asked && rec.nothing_in_a_row >= KEEP_IT_TIMES && rec.nothing_since_ms.is_some_and(|s| since(now_ms, s) >= KEEP_IT_MS)
}

/// 1 proposes, 2 works with a checker, 3 works alone. Not set: 1.
pub fn freedom(rec: &LoopRecord) -> u8 {
    rec.freedom.clamp(1, 3)
}

/// One step less freedom after a failure; `Some`: the new one. Only a person
/// gives more.
pub fn freedom_after(rec: &mut LoopRecord, failed: bool) -> Option<u8> {
    if !failed || rec.freedom <= 1 {
        return None;
    }
    rec.freedom = freedom(rec) - 1;
    Some(rec.freedom)
}
