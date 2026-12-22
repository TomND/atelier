//! What people decide about their goals and requests: verdicts, levels,
//! merges, *not now*, the lines of "done when", and which todos of an old
//! book become requests. Proofs are here too: everybody adds them.

use serde_json::json;

use super::ops::{clean_body, clean_labels, clean_title, record};
use super::rules::{self, Ask, may};
use super::*;

/// Runs one of these operations.
pub(super) fn run(book: &mut TodoBook, op: TodoOp, actor: &Actor, ctx: &Ctx) -> Result<Applied, String> {
    let mut out = Applied::default();
    match op {
        TodoOp::Verdict { id, verdict, comment } => book.verdict(&id, verdict, comment.as_deref(), actor, ctx, &mut out)?,
        TodoOp::SetLevel { id, level } => book.set_level(&id, level, actor, ctx, &mut out)?,
        TodoOp::Merge { id, into } => book.merge(&id, &into, actor, ctx, &mut out)?,
        TodoOp::NotNow { id, until_ms } => {
            let i = book.index(&id)?;
            let id = book.todos[i].id.clone();
            may(&book.todos[i], actor, ctx, Ask::Decide)?;
            if book.todos[i].status != Status::Proposed {
                return Err(format!("{id} is not a proposal (it is {})", book.todos[i].status.label().to_lowercase()));
            }
            if until_ms <= ctx.now {
                return Err("\"not now\" needs a time that is still to come".into());
            }
            book.todos[i].later_ms = Some(until_ms);
            record(&mut book.todos[i], actor, ctx.now, LogKind::History, format!("not now: back on {}", date(until_ms)));
            out.message = format!("{id} is back in Intake on {}.", date(until_ms));
            out.changed.push(id);
        }
        TodoOp::AddProof { id, proof } => {
            let i = book.index(&id)?;
            let id = book.todos[i].id.clone();
            book.not_held_by_another(i, actor, ctx)?;
            let (proofs, waits) = rules::check_all(vec![proof], actor, ctx)?;
            let (kind, target) = proofs.first().map(|p| (p.kind.clone(), p.target.clone())).unwrap_or_default();
            book.keep_proofs(i, proofs, actor, ctx.now)?;
            out.message = format!("Proof on {id}: {kind} {target}{}.", if waits { " (Atelier looks whether it is merged)" } else { "" });
            out.changed.push(id);
        }
        TodoOp::SetDone { id, index, state, proof } => {
            let i = book.index(&id)?;
            let (id, count) = (book.todos[i].id.clone(), book.todos[i].done_when.len());
            if book.todos[i].level != Level::Goal {
                return Err(format!("{id} is a {}: only a goal has lines of \"done when\"", book.todos[i].level.word()));
            }
            if index >= count {
                return Err(if count == 0 { format!("{id} has no lines of \"done when\"") } else { format!("{id} has {count} line(s) of \"done when\": pick 1 to {count}") });
            }
            if state == DoneState::Unknown {
                return Err("a line is open, partly or proven".into());
            }
            let owner = rules::owner(actor, ctx);
            if !owner && book.todos[i].status.closed() {
                return Err(format!("{id} is {}: its lines are the user's now", book.todos[i].status.label().to_lowercase()));
            }
            if !owner && state != DoneState::Open && proof.is_none() {
                return Err(format!("a line of {id} is {} only with a proof (--proof KIND:TARGET)", state_word(state)));
            }
            let given = proof.is_some();
            let (proofs, waits) = rules::check_all(proof.into_iter().collect(), actor, ctx)?;
            // A pull request that may still be open proves nothing yet.
            let state = if waits && !owner && state == DoneState::Proven { DoneState::Partly } else { state };
            let line = &mut book.todos[i].done_when[index];
            if !owner {
                let step = |state: DoneState| [DoneState::Open, DoneState::Partly, DoneState::Proven].iter().position(|s| *s == state).unwrap_or(0);
                let weaker = line.proof.as_ref().is_some_and(Proof::checked) && !proofs.first().is_some_and(Proof::checked);
                if step(state) < step(line.state) || weaker {
                    return Err(format!("“{}” of {id} is {} already: only the user lowers a line or takes its proof away", line.text, state_word(line.state)));
                }
            }
            line.state = state;
            if given || state == DoneState::Open {
                line.proof = proofs.into_iter().next();
            }
            let text = line.text.clone();
            record(&mut book.todos[i], actor, ctx.now, LogKind::History, format!("“{text}” is {}", state_word(state)));
            out.message = format!("{id}: “{text}” is {}.", state_word(state));
            out.changed.push(id);
        }
        TodoOp::Candidates { labels } => {
            rules::only_owner(actor, ctx, "choose which old todos become requests")?;
            if book.migration.is_none() {
                return Err("this book was not migrated: there is nothing to choose".into());
            }
            let labels = clean_labels(&labels)?;
            let has = |t: &Todo| t.labels.iter().any(|l| labels.iter().any(|w| w.eq_ignore_ascii_case(l) || w.to_lowercase() == l.to_lowercase()));
            let candidates: Vec<String> = book.todos.iter().filter(|t| may_lift(t) && has(t)).map(|t| t.id.clone()).collect();
            if !labels.is_empty() && candidates.is_empty() {
                return Err(format!("no open step has the label {}", labels.join(" or ")));
            }
            out.message = if labels.is_empty() { "The old todos stay steps.".into() } else { format!("{} old todo(s) may become requests.", candidates.len()) };
            if let Some(migration) = &mut book.migration {
                (migration.labels, migration.decided, migration.candidates) = (labels, candidates.is_empty(), candidates);
            }
        }
        TodoOp::KeepSteps { ids } => {
            rules::only_owner(actor, ctx, "choose which old todos become requests")?;
            let ids = ids.iter().map(|id| book.todo_id(id)).collect::<Result<Vec<_>, _>>()?;
            book.settle(&ids);
            out.message = format!("{} old todo(s) stay steps.", ids.len());
        }
        TodoOp::SourceChanged { id, title, body, origin, suggestion } => {
            if ctx.via != Via::Service {
                return Err("only Atelier itself takes over what changed at a source".into());
            }
            let i = book.index(&id)?;
            let id = book.todos[i].id.clone();
            if book.todos[i].level != Level::Request {
                return Err(format!("{id} is not a request: only a request is linked to a ticket"));
            }
            let (title, body) = (title.map(|t| clean_title(&t)).transpose()?, body.map(|b| clean_body(&b)).transpose()?);
            let todo = &mut book.todos[i];
            if let Some(new) = &origin
                && todo.origin.as_ref().is_some_and(|old| (&old.source, &old.key) != (&new.source, &new.key))
            {
                return Err(format!("{id} is linked to another ticket"));
            }
            if todo.origin.is_none() && origin.is_none() && (title.is_some() || body.is_some()) {
                return Err(format!("{id} is not linked to a ticket"));
            }
            let words = (title.as_ref().is_some_and(|t| *t != todo.title), body.as_ref().is_some_and(|b| *b != todo.body));
            todo.title = title.unwrap_or_else(|| std::mem::take(&mut todo.title));
            todo.body = body.unwrap_or_else(|| std::mem::take(&mut todo.body));
            todo.origin = origin.or_else(|| todo.origin.take());
            todo.suggestion = suggestion.or_else(|| todo.suggestion.take());
            let what = match words {
                (true, true) => "the title and the text changed at the source",
                (true, false) => "the title changed at the source",
                (false, true) => "the text changed at the source",
                (false, false) => "",
            };
            if !what.is_empty() {
                record(&mut book.todos[i], actor, ctx.now, LogKind::History, what.into());
            }
            out.message = format!("{id} follows its ticket.");
            out.changed.push(id);
        }
        other => return Err(format!("{} is not a todo operation", other.word())),
    }
    Ok(out)
}

fn state_word(state: DoneState) -> &'static str {
    match state {
        DoneState::Open => "open",
        DoneState::Partly => "partly done",
        DoneState::Proven => "proven",
        DoneState::Unknown => "unknown",
    }
}

/// An open step: what the person may lift out of an old book.
fn may_lift(todo: &Todo) -> bool {
    todo.level == Level::Step && todo.status.open()
}

impl TodoBook {
    fn verdict(&mut self, id: &str, kind: VerdictKind, comment: Option<&str>, actor: &Actor, ctx: &Ctx, out: &mut Applied) -> Result<(), String> {
        let i = self.index(id)?;
        let todo = &self.todos[i];
        let (id, from) = (todo.id.clone(), todo.status);
        may(todo, actor, ctx, Ask::Decide)?;
        if !todo.level.peoples() && todo.lane != Some(Lane::Show) {
            return Err(format!("{id} is a step that nobody is asked to judge: close, reopen or cancel it"));
        }
        match from {
            Status::Proposed => return Err(format!("{id} is a proposal: accept or decline it first")),
            Status::Canceled => return Err(format!("{id} is canceled: reopen it first")),
            _ => {}
        }
        let comment = rules::optional(comment, "comment")?;
        match kind {
            VerdictKind::Good => {
                self.set_status(i, Status::Done, Some(Resolution::Done), actor, ctx.now);
                out.message = format!("{id} is accepted as done.");
            }
            VerdictKind::NotRight => {
                if comment.is_none() {
                    return Err(format!("say what is not right with {id}"));
                }
                let live = self.todos[i].claimed_by.as_ref().map(|c| c.by.session.as_deref().is_none_or(|s| ctx.live.as_ref().is_none_or(|live| live.contains(s))));
                if live == Some(false) {
                    // Nobody works on it any more: ready for the next one.
                    self.todos[i].claimed_by = None;
                }
                let to = if live == Some(true) { Status::InProgress } else { Status::Todo };
                self.set_status(i, to, None, actor, ctx.now);
                out.message = format!("{id} is not right yet: back to {}.", to.label().to_lowercase());
            }
            VerdictKind::Unknown => return Err("a verdict is good or not right".into()),
        }
        if self.todos[i].status != from {
            out.events.push(self.status_event(i, from, actor));
        }
        self.keep_verdict(i, kind, comment, actor, ctx.now, out);
        out.changed.push(id);
        Ok(())
    }

    /// Stores a verdict; its words are a note too, where agents read them.
    pub(super) fn keep_verdict(&mut self, i: usize, kind: VerdictKind, comment: Option<String>, actor: &Actor, now: u64, out: &mut Applied) {
        let word = if kind == VerdictKind::Good { "good" } else { "not right" };
        let comment = comment.unwrap_or_default();
        let text = if comment.is_empty() { format!("verdict: {word}") } else { format!("verdict: {word}: {comment}") };
        record(&mut self.todos[i], actor, now, if comment.is_empty() { LogKind::History } else { LogKind::Note }, text);
        self.todos[i].verdict = Some(Verdict { kind, comment: comment.clone(), by: actor.clone(), ms: now });
        let round = self.todos[i].round.clone().unwrap_or_default();
        out.events.push(self.event("todo.verdict", i, actor, json!({ "verdict": kind, "comment": comment, "round": round })));
    }

    fn set_level(&mut self, id: &str, level: Level, actor: &Actor, ctx: &Ctx, out: &mut Applied) -> Result<(), String> {
        let i = self.index(id)?;
        let (id, from) = (self.todos[i].id.clone(), self.todos[i].level);
        may(&self.todos[i], actor, ctx, Ask::Decide)?;
        if level == Level::Unknown {
            return Err("a todo is a goal, a request or a step".into());
        }
        // Looked at: no longer a candidate, whatever was chosen.
        self.settle(std::slice::from_ref(&id));
        if from == level {
            out.message = format!("{id} is a {} already.", level.word());
            return Ok(());
        }
        let stay: Vec<&str> = self.children(&id).into_iter().filter(|c| !parent_allowed(c.level, level)).map(|c| c.id.as_str()).collect();
        if !stay.is_empty() {
            return Err(format!("{id} cannot be a {}: {} cannot be under one (move them first)", level.word(), stay.join(", ")));
        }
        let keeps = self.todos[i].parent.as_deref().and_then(|p| self.todo(p)).is_some_and(|p| parent_allowed(level, p.level));
        if !keeps {
            self.todos[i].parent = None;
        }
        self.todos[i].level = level;
        if (from == Level::Goal) != (level == Level::Goal) {
            // Goals have an order of their own.
            self.todos[i].rank = self.end_rank(&self.todos[i].board, self.todos[i].status, level == Level::Goal, &id);
        }
        record(&mut self.todos[i], actor, ctx.now, LogKind::History, format!("{} → {}", from.word(), level.word()));
        out.message = format!("{id} is a {} now.", level.word());
        out.changed.push(id);
        Ok(())
    }

    /// What waits for `id` waits for `into` from now on; not where that
    /// would be a circle (a warning says so).
    fn wait_for_the_other(&mut self, id: &str, into: &str, actor: &Actor, now: u64, out: &mut Applied) {
        for w in 0..self.todos.len() {
            if self.todos[w].id == id || !self.todos[w].blocked_by().any(|b| same_id(b, id)) {
                continue;
            }
            let waiting = self.todos[w].id.clone();
            self.todos[w].relations.retain(|r| !(r.kind == RelKind::BlockedBy && same_id(&r.id, id)));
            if waiting != into && self.waits_for(into, &waiting) {
                out.warnings.push(format!("{waiting} no longer waits for {id}, and not for {into}, which waits for {waiting}"));
            } else if waiting != into && !self.todos[w].blocked_by().any(|b| same_id(b, into)) {
                self.todos[w].relations.push(Relation { kind: RelKind::BlockedBy, id: into.to_owned() });
            }
            record(&mut self.todos[w], actor, now, LogKind::History, format!("{id} was merged into {into}"));
            out.changed.push(waiting);
        }
    }

    fn merge(&mut self, id: &str, into: &str, actor: &Actor, ctx: &Ctx, out: &mut Applied) -> Result<(), String> {
        let (i, to) = (self.index(id)?, self.index(into)?);
        let (id, into) = (self.todos[i].id.clone(), self.todos[to].id.clone());
        may(&self.todos[i], actor, ctx, Ask::Decide)?;
        if i == to {
            return Err(format!("{id} cannot be merged into itself"));
        }
        let from = self.todos[i].status;
        if from.closed() {
            return Err(format!("{id} is {} already", from.label().to_lowercase()));
        }
        if !self.todos[to].status.open() {
            return Err(format!("{into} is {}: merge into something that is open", self.todos[to].status.label().to_lowercase()));
        }
        if self.todos[i].level.peoples() && !self.todos[to].level.peoples() {
            return Err(format!("{into} is a step: a {} is merged into a goal or a request", self.todos[i].level.word()));
        }
        let level = self.todos[to].level;
        let children: Vec<String> = self.children(&id).iter().map(|c| c.id.clone()).collect();
        for child in &children {
            if self.todo(child).is_none_or(|c| !parent_allowed(c.level, level)) || self.descends_from(&into, child) {
                return Err(format!("{child} is under {id} and cannot be under {into}: move it first"));
            }
        }
        let old = self.todos[i].clone();
        let mut text = format!("the same ask, merged: {id} {}", old.said());
        if let Some(asked) = &old.requested_by {
            let who = [asked.person.as_str(), asked.source.as_str(), asked.link.as_str()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ");
            text.push_str(&format!("\nAsked by {who}: {}", old.text_for_agents(&asked.words)));
        }
        if !old.body.is_empty() {
            text.push_str(&format!("\n{}", old.text_for_agents(&old.body)));
        }
        if text.chars().count() > MAX_TEXT {
            text = text.chars().take(MAX_TEXT - 1).collect::<String>() + "…";
        }
        record(&mut self.todos[to], actor, ctx.now, LogKind::Note, text);
        for link in old.links {
            let target = &mut self.todos[to];
            if target.links.iter().any(|l| l.kind == link.kind && l.target == link.target) {
                continue;
            }
            if target.links.len() >= MAX_LINKS {
                out.warnings.push(format!("{into} has {MAX_LINKS} links: the other ones stay on {id}"));
                break;
            }
            target.links.push(link);
        }
        for todo in &mut self.todos {
            if children.contains(&todo.id) {
                todo.parent = Some(into.clone());
            }
        }
        self.wait_for_the_other(&id, &into, actor, ctx.now, out);
        let relation = Relation { kind: RelKind::DuplicateOf, id: into.clone() };
        if !self.todos[i].relations.contains(&relation) {
            self.todos[i].relations.truncate(MAX_RELATIONS - 1);
            self.todos[i].relations.push(relation);
        }
        self.set_status(i, Status::Canceled, Some(Resolution::Duplicate), actor, ctx.now);
        let mut event = self.status_event(i, from, actor);
        event.data["resolution"] = Resolution::Duplicate.word().into();
        out.events.push(event);
        out.message = format!("Merged {id} into {into} {}.", self.todos[to].said());
        let waited = std::mem::take(&mut out.changed);
        out.changed.extend([id, into]);
        out.changed.extend(children);
        out.changed.extend(waited);
        Ok(())
    }

    /// Adds checked proofs to a todo; one it has already is replaced.
    pub(super) fn keep_proofs(&mut self, i: usize, proofs: Vec<Proof>, actor: &Actor, now: u64) -> Result<(), String> {
        for proof in proofs {
            let todo = &mut self.todos[i];
            let text = format!("proof: {} {}{}", proof.kind, proof.target, if proof.checked() { " (checked)" } else { "" });
            match todo.proof.iter().position(|p| p.same(&proof)) {
                Some(old) => todo.proof[old] = proof,
                None if todo.proof.len() >= MAX_LINKS => return Err(format!("a todo has at most {MAX_LINKS} proofs")),
                None => todo.proof.push(proof),
            }
            record(todo, actor, now, LogKind::History, text);
        }
        Ok(())
    }

    /// The todos of an old book the person has still to decide about.
    pub fn candidates(&self) -> Vec<&Todo> {
        let Some(migration) = self.migration.as_ref().filter(|m| !m.decided) else { return Vec::new() };
        migration.candidates.iter().filter_map(|id| self.todo(id)).filter(|t| may_lift(t)).collect()
    }

    /// The person decided about these candidates.
    fn settle(&mut self, ids: &[String]) {
        let Some(migration) = self.migration.as_mut().filter(|m| !m.candidates.is_empty()) else { return };
        migration.candidates.retain(|c| !ids.iter().any(|id| same_id(id, c)));
        migration.decided = migration.candidates.is_empty();
    }
}
