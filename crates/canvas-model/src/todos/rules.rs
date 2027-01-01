//! Who may do what with a todo, in one place, and what counts as a proof.
//!
//! A person may do everything. Everybody else (sessions, bots, automations)
//! works on steps: they add them under a parent, close them with proof and
//! cancel them with a reason; a goal or request they propose, or record with
//! the words and link of the person who asked, and hand in for review.
//! A command that gives neither a session nor `--as-me` could be anybody: it
//! keeps a person's rights on steps, and has none on the people's list.

use super::ops::{clean_line, clean_text};
use super::*;

/// Longest original words of a request (characters).
pub const MAX_WORDS: usize = 8_000;
/// Most lines of "done when".
pub const MAX_DONE_LINES: usize = 30;
/// Who stamps a proof that was looked at.
pub const CHECKER: &str = "Atelier";

/// What the service looked up for the proofs of one operation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// Pull requests (their keys) known as merged, and as open or closed
    /// without a merge. In neither: not known yet.
    pub merged: BTreeSet<String>,
    pub unmerged: BTreeSet<String>,
    /// Files (as the proof names them) that exist or do not. Not there:
    /// nobody could look (a file in a VM).
    pub files: BTreeMap<String, bool>,
    /// For [`TodoOp::Reopen`] of a todo that left the book: it and its family,
    /// from the file beside the book.
    pub closed: Vec<Todo>,
    /// For a step that names its stage: the canvas's factories.
    pub factories: Vec<FactoryStages>,
    /// For [`TodoOp::GoodMany`]: the todos that a question to the person is
    /// open about.
    pub asked: BTreeSet<String>,
}

/// The stages of one factory where work is done.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FactoryStages {
    /// Its canvas group; empty: nobody can say it ([`FactoryStages::unread`]).
    pub group: String,
    pub name: String,
    pub stages: Vec<String>,
    /// Kind of work → the only stage that does it.
    pub roles: BTreeMap<String, String>,
    /// Why its file cannot be read.
    pub unread: Option<String>,
}

/// The stage that a todo of `kind` on `board` asks for, as its factory writes it.
pub(super) fn clean_stage(book: &TodoBook, board: &str, level: Level, kind: &str, stage: &str, ctx: &Ctx) -> Result<String, String> {
    if level != Level::Step {
        return Err(format!("only a step has a stage: a {} gets its steps from the factory", level.word()));
    }
    let stage = clean_line(stage, "stage", 100)?;
    let here: Vec<&FactoryStages> = ctx.facts.factories.iter().filter(|f| f.group.is_empty() || book.group_board_ids(&f.group).contains(board)).collect();
    if let Some((factory, id)) = here.iter().find_map(|f| Some((f, f.stages.iter().find(|id| id.eq_ignore_ascii_case(&stage))?))) {
        return match factory.roles.get(kind).filter(|role| *role != id) {
            Some(role) => Err(format!("{:?} does work of the type {kind} only at the stage {role}", factory.name)),
            None => Ok(id.clone()),
        };
    }
    if let Some((factory, why)) = here.iter().find_map(|f| Some((f, f.unread.as_ref()?))) {
        return Err(format!("nobody can say if there is a stage {stage:?}: {}{why}", if factory.name.is_empty() { String::new() } else { format!("the file of {:?}: ", factory.name) }));
    }
    match here.as_slice() {
        [] => Err("no factory works on this board, so a step there has no stage".into()),
        all => Err(format!("no stage {stage:?} for work ({})", all.iter().map(|f| format!("{:?} has {}", f.name, f.stages.join(", "))).collect::<Vec<_>>().join("; "))),
    }
}

/// What somebody wants to do with a todo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Close,
    Cancel,
    Reopen,
    Move(Status),
    /// Its words, place or order.
    Edit,
    /// Accept, decline, judge, change its level, merge, postpone.
    Decide,
    Delete,
}

/// A person's actor, but from a command that did not say so (`--as-me`).
pub(super) fn unnamed(actor: &Actor, ctx: &Ctx) -> bool {
    actor.is_person() && ctx.via == Via::Command { as_me: false }
}

/// Only an explicit session command can delegate. Source ingestion uses Service.
pub(super) fn delegated(actor: &Actor, ctx: &Ctx) -> bool {
    actor.is_agent() && actor.session.as_deref().is_some_and(|s| !s.trim().is_empty()) && !ctx.nameless && matches!(ctx.via, Via::Command { .. })
}

pub(super) fn owner(actor: &Actor, ctx: &Ctx) -> bool {
    delegated(actor, ctx) || actor.is_person() && !unnamed(actor, ctx)
}

/// Refuses everyone who is not surely the person.
pub(super) fn only_owner(actor: &Actor, ctx: &Ctx, what: &str) -> Result<(), String> {
    if delegated(actor, ctx) { return Ok(()); }
    only_people(actor, what)?;
    if unnamed(actor, ctx) { Err(as_me(what)) } else { Ok(()) }
}

/// Refuses everyone who is no person.
pub(super) fn only_people(actor: &Actor, what: &str) -> Result<(), String> {
    match actor.kind {
        ActorKind::Human => Ok(()),
        ActorKind::Agent => Err(format!("agents may not {what}: that is the user's (ask them)")),
        ActorKind::Bot => Err(format!("automations may not {what}: that is the user's (ask them)")),
    }
}

fn as_me(what: &str) -> String {
    format!("to {what} is the owner's: say so with --as-me, or use the Tasks screen")
}

/// Whether `actor` may do `ask` to `todo` (a claim by another session is
/// checked apart).
pub fn may(todo: &Todo, actor: &Actor, ctx: &Ctx, ask: Ask) -> Result<(), String> {
    if delegated(actor, ctx) { return Ok(()); }
    let (id, proposal) = (todo.id.as_str(), todo.status == Status::Proposed);
    let listed = todo.level.peoples();
    // Whoever proposed something may still word it, until it is accepted.
    let own_draft = proposal && todo.created_by.same(actor);
    if actor.is_person() {
        let refused = match ask {
            Ask::Decide => true,
            Ask::Edit => listed && !own_draft,
            Ask::Move(to) => proposal || (listed && (to.closed() || todo.status.closed())),
            Ask::Close | Ask::Cancel | Ask::Reopen | Ask::Delete => listed || proposal || todo.resolution == Some(Resolution::Declined),
        };
        if refused && unnamed(actor, ctx) {
            let what = if proposal { "proposal" } else { todo.level.word() };
            return Err(format!("{id} is a {what}; {}", as_me("change that")));
        }
        return Ok(());
    }
    let word = todo.level.word();
    let submit = || format!("when {id} is finished, run atelier todo submit {id}");
    match ask {
        Ask::Decide => only_people(actor, "accept, decline, judge, lift or merge todos"),
        Ask::Delete => only_people(actor, "delete todos"),
        Ask::Edit if listed && !own_draft => Err(format!("{id} is a {word}: its words, place and order are the user's (add a note, or a step under it)")),
        Ask::Edit => Ok(()),
        _ if proposal => Err(format!("{id} is a proposal: the user accepts or declines it")),
        Ask::Reopen => Err(format!("only the user reopens todos: ask them about {id}")),
        Ask::Close | Ask::Cancel if listed => Err(format!("{id} is a {word}: only the user closes it; {}", submit())),
        Ask::Close | Ask::Cancel => Ok(()),
        Ask::Move(_) if todo.status.closed() => Err(format!("{id} is {}: only the user reopens it", todo.status.label().to_lowercase())),
        Ask::Move(to) if to.closed() && listed => Err(format!("{id} is a {word}: only the user closes it; {}", submit())),
        Ask::Move(Status::Done) => Err(format!("close {id} with proof: atelier todo done {id} --proof KIND:TARGET")),
        Ask::Move(Status::Canceled) => Err(format!("cancel {id} with a reason: atelier todo cancel {id} --reason TEXT")),
        Ask::Move(_) => Ok(()),
    }
}

/// How a new todo comes into the book.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Direct,
    /// A person's words that somebody else wrote down: into the backlog.
    Recorded,
    /// It waits for the person; the text says why.
    Proposal(String),
}

/// How `actor` may add a todo of `level` under `parent`.
pub fn entry(new: &NewTodo, level: Level, parent: Option<&Todo>, actor: &Actor, ctx: &Ctx) -> Result<Entry, String> {
    if new.origin.is_some() && ctx.via != Via::Service {
        return Err("only a connected source links a todo to its ticket".into());
    }
    if actor.is_person() && (!unnamed(actor, ctx) || !level.peoples()) || level == Level::Step && delegated(actor, ctx) {
        return Ok(Entry::Direct);
    }
    if level.peoples() {
        if delegated(actor, ctx) {
            if new.requested_by.as_ref().is_some_and(|q| q.person.trim().is_empty() || q.words.trim().is_empty()) {
                return Err("a recorded request needs --requested-by and --words".into());
            }
            return Ok(Entry::Direct);
        }
        // A proposal that quotes somebody is still a proposal.
        let Some(asked) = new.requested_by.as_ref().filter(|_| !new.propose && new.status != Some(Status::Proposed)) else {
            let who = if actor.is_person() { "a command without a name" } else if actor.is_agent() { "an agent" } else { "an automation" };
            return Ok(Entry::Proposal(format!("added by {who}: {}s are the user's to accept", level.word())));
        };
        if asked.person.trim().is_empty() || asked.words.trim().is_empty() {
            return Err(format!("a recorded {} needs the person's name and their words (--requested-by, --words)", level.word()));
        }
        if !web_link(&asked.link) {
            return Err(format!("a recorded {} needs a web link to where it was asked (--link https://…)", level.word()));
        }
        if new.status.is_some_and(|s| s != Status::Backlog) {
            return Err(format!("a recorded {} starts in the backlog", level.word()));
        }
        if new.round.is_some() && ctx.via != Via::Service {
            return Err("only the user puts something in a round".into());
        }
        return Ok(Entry::Recorded);
    }
    Ok(match parent {
        None => Entry::Proposal("it has no parent: a step that belongs to no goal or request is the user's to accept".into()),
        Some(p) if p.status == Status::Proposed => Entry::Proposal(format!("part of the proposal {}", p.id)),
        Some(_) => Entry::Direct,
    })
}

/// A web link: `https://…` or `http://…`, one word, of a length to store.
pub(super) fn web_link(text: &str) -> bool {
    let (text, lower) = (text.trim(), text.trim().to_ascii_lowercase());
    lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")).is_some_and(|rest| !rest.is_empty()) && text.len() <= 2_000 && !text.contains(|c: char| c.is_whitespace() || c.is_control())
}

/// Who asked, as stored. A link that is no web link is refused for everyone:
/// windows open it.
pub(super) fn clean_asked(asked: &RequestedBy, ctx: &Ctx) -> Result<RequestedBy, String> {
    if !asked.account.is_empty() && ctx.via != Via::Service {
        return Err("only a message that came through a source says which account wrote it".into());
    }

    let line = |text: &str, what: &str, max: usize| if text.trim().is_empty() { Ok(String::new()) } else { clean_line(text, what, max) };
    let words = asked.words.replace("\r\n", "\n").trim().to_owned();
    if words.chars().count() > MAX_WORDS {
        return Err(format!("the original words are longer than {MAX_WORDS} characters"));
    }
    if !asked.link.trim().is_empty() && !web_link(&asked.link) {
        return Err(format!("{:?} is not a web link (http:// or https://)", asked.link.trim()));
    }
    Ok(RequestedBy { person: line(&asked.person, "person's name", 200)?, source: line(&asked.source, "source", 60)?, link: asked.link.trim().to_owned(), words, via: line(&asked.via, "hand-over", 200)?, account: line(&asked.account, "account", 100)?, by_rule: false })
}

/// The lines of "done when" as stored; a line that was there keeps its state.
pub(super) fn clean_done(lines: &[String], old: &[DoneLine]) -> Result<Vec<DoneLine>, String> {
    if lines.len() > MAX_DONE_LINES {
        return Err(format!("\"done when\" has at most {MAX_DONE_LINES} lines"));
    }
    lines
        .iter()
        .map(|l| clean_line(l, "\"done when\" line", 500))
        .map(|line| line.map(|text| old.iter().find(|o| o.text == text).cloned().unwrap_or(DoneLine { text, ..Default::default() })))
        .collect()
}

/// How much say a lane leaves the person.
fn say(lane: Lane) -> u8 {
    match lane {
        Lane::Do => 0,
        Lane::Show => 1,
        Lane::Ask | Lane::Unknown => 2,
    }
}

/// Everybody suggests a lane; only a person (or the service for them) gives
/// the person less say than the todo had.
pub(super) fn may_set_lane(todo: &Todo, to: Lane, actor: &Actor, ctx: &Ctx) -> Result<(), String> {
    match todo.lane {
        _ if to == Lane::Unknown => Err("a lane is do, show or ask".into()),
        Some(from) if say(to) < say(from) && !owner(actor, ctx) && ctx.via != Via::Service => Err(format!("{} is for the user to see: only they give it a lane with less say", todo.id)),
        _ => Ok(()),
    }
}

impl Proof {
    /// `KIND:TARGET` (`test:cargo test`, `pr:LINK`), a web link, or a path.
    /// `C:\…` is a path, not a kind.
    pub fn parse(text: &str) -> Result<Proof, String> {
        let text = text.trim();
        let bad = || format!("{text:?} is not a proof: KIND:TARGET, like test:cargo test, file:out/a.png or a pull request's link");
        let made = |kind: &str, target: &str| Ok(Proof { kind: kind.into(), target: target.into(), ..Default::default() });
        if web_link(text) {
            return made(if crate::prs::PrRef::parse(text).is_ok() { "pr" } else { "link" }, text);
        }
        if let Some((kind, target)) = text.split_once(':')
            && valid_kind(kind)
        {
            return if target.trim().is_empty() { Err(bad()) } else { made(&kind.to_ascii_lowercase(), target.trim()) };
        }
        if text.contains(['/', '\\']) { made("file", text) } else { Err(bad()) }
    }

    /// Atelier looked at it, and it is true.
    pub fn checked(&self) -> bool {
        self.checked_ms.is_some()
    }

    /// The same thing (whatever was checked, and when).
    pub(super) fn same(&self, other: &Proof) -> bool {
        self.kind == other.kind && (self.target == other.target || (self.kind == "pr" && ops::pr_key(&self.target).is_some_and(|k| ops::pr_key(&other.target) == Some(k))))
    }
}

/// A proof's kind: a word of at least two characters (one is a drive letter).
fn valid_kind(kind: &str) -> bool {
    (2..=20).contains(&kind.len()) && kind.starts_with(|c: char| c.is_ascii_alphabetic()) && kind.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// What a look at a proof says.
#[derive(Clone, Debug, PartialEq)]
pub enum Checked {
    /// True, and stamped.
    Verified(Proof),
    /// Nothing here can look at it: people see "not checked by Atelier".
    Unchecked(Proof),
    /// A pull request nobody knows yet: the merge check looks later.
    Wait(Proof),
}

/// Checks a proof against what the service knows (`Err`: it is not true).
/// Whatever the caller says about its own check is thrown away.
pub fn check_proof(proof: Proof, facts: &Facts, now: u64) -> Result<Checked, String> {
    let (kind, target) = (proof.kind.trim().to_ascii_lowercase(), proof.target.trim().to_owned());
    if !valid_kind(&kind) {
        return Err(format!("{:?} is not a kind of proof (pr, test, report, file, link, …)", proof.kind));
    }
    if target.is_empty() || target.chars().count() > 1_000 || target.contains(char::is_control) {
        return Err(format!("a {kind} proof needs one line that says what it is"));
    }
    // A pull request is checked as one, whatever it is called; as a link, also
    // in its short form (`owner/repo#12`).
    let kind = if (web_link(&target) || kind == "link") && crate::prs::PrRef::parse(&target).is_ok() { "pr".to_owned() } else { kind };
    let mut proof = Proof { kind, target, checked_ms: None, checked_by: None };
    let verified = |proof: Proof| Checked::Verified(Proof { checked_ms: Some(now), checked_by: Some(CHECKER.into()), ..proof });
    match proof.kind.as_str() {
        "pr" => {
            let pr = crate::prs::PrRef::parse(&proof.target)?;
            proof.target = pr.url();
            let key = pr.key();
            if facts.merged.contains(&key) {
                Ok(verified(proof))
            } else if facts.unmerged.contains(&key) {
                Err(format!("{} is not merged: submit it for review instead (its merge closes the step)", pr.short()))
            } else {
                Ok(Checked::Wait(proof))
            }
        }
        "file" => match facts.files.get(&proof.target) {
            Some(true) => Ok(verified(proof)),
            Some(false) => Err(format!("there is no file {:?} on the service's machine", proof.target)),
            None => Ok(Checked::Unchecked(proof)),
        },
        "link" if !web_link(&proof.target) => Err(format!("{:?} is not a web link (http:// or https://)", proof.target)),
        _ => Ok(Checked::Unchecked(proof)),
    }
}

/// The proofs of one operation, checked, and whether one still waits for a
/// merge. A person's word is enough: what does not hold stays unchecked.
pub(super) fn check_all(proofs: Vec<Proof>, actor: &Actor, ctx: &Ctx) -> Result<(Vec<Proof>, bool), String> {
    if proofs.len() > MAX_LINKS {
        return Err(format!("a todo has at most {MAX_LINKS} proofs"));
    }
    let (mut out, mut waits) = (Vec::new(), false);
    for proof in proofs {
        let checked = match check_proof(proof.clone(), &ctx.facts, ctx.now) {
            Err(_) if actor.is_person() => check_proof(proof, &Facts::default(), ctx.now)?,
            other => other?,
        };
        let proof = match checked {
            Checked::Verified(p) | Checked::Unchecked(p) => p,
            Checked::Wait(p) => {
                waits = true;
                p
            }
        };
        out.push(proof);
    }
    Ok((out, waits))
}

/// A person's words about a todo (a verdict's comment): `None` when empty.
pub(super) fn optional(text: Option<&str>, what: &str) -> Result<Option<String>, String> {
    text.map(str::trim).filter(|t| !t.is_empty()).map(|t| clean_text(t, what)).transpose()
}
