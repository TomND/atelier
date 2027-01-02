//! The todo book as the Keeper sees it, and what the Keeper changes in it.
//! Pure functions on a [`TodoBook`]: the service holds the book.

use std::collections::{BTreeMap, BTreeSet};

use canvas_model::todos::{Actor, ActorKind, Lane, Level, Made, NewTodo, RelKind, Resolution, Status, Todo, TodoBook, TodoEvent, TodoOp, TodoUpdate, VerdictKind, Via};
use canvas_model::works::keeper::KEEPER;
use canvas_model::works::keeper::live::CLEAN_UP;
use canvas_model::works::keeper::queue::{ItemClass, Judged, NeedState, ReviewBy, WorkItem};
use canvas_model::works::keeper::talk::PlannedStep;
use sha2::{Digest, Sha256};

/// Parents above one todo that are looked at (a circle ends).
const MAX_CHAIN: usize = 50;
/// The words of a verdict that a worker reads (characters).
const MAX_SAID: usize = 1_000;
/// How long a closed todo tells the verdict that closed it.
const JUDGED_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Chat → the accounts there that are the person (`owners` of the factory's file).
type Owners = BTreeMap<String, Vec<String>>;

/// `owners`, and those whose messages the approved file accepts at once.
#[derive(Clone, Copy)]
struct Chats<'a> {
    owners: &'a Owners,
    at_once: &'a Owners,
}

/// The open todos of the boards of `group`. One that waits for a day of the
/// person (*Not now*) is not among them.
pub fn items(book: &TodoBook, group: &str, now_ms: u64, owners: &Owners, at_once: &Owners) -> Vec<WorkItem> {
    let owners = Chats { owners, at_once };
    let boards = book.group_board_ids(group);
    let all: BTreeMap<&str, &Todo> = book.todos.iter().map(|todo| (todo.id.as_str(), todo)).collect();
    let mut open: Vec<&Todo> = book.todos.iter().filter(|todo| boards.contains(&todo.board) && todo.status.open() && todo.archived_ms.is_none() && todo.later_ms.is_none_or(|until| until <= now_ms)).collect();
    // The person's order; a sort that is stable keeps the order of the book.
    open.sort_by(|a, b| (a.priority, &a.rank).cmp(&(b.priority, &b.rank)));
    let goals: BTreeMap<&str, u32> = open.iter().filter(|todo| todo.level == Level::Goal).enumerate().map(|(n, todo)| (todo.id.as_str(), n as u32)).collect();
    let mut steps: BTreeMap<&str, u32> = BTreeMap::new();
    for parent in open.iter().filter(|todo| todo.status != Status::InReview).filter_map(|todo| todo.parent.as_deref()) {
        *steps.entry(parent).or_default() += 1;
    }
    // Also those in the archive, and those that left the book: they show that a request had steps.
    let mut closed: BTreeMap<&str, u32> = book.todos.iter().filter_map(|todo| Some((todo.id.as_str(), todo.left.map(|left| left.steps + left.asked)?))).collect();
    for parent in book.todos.iter().filter(|todo| todo.status == Status::Done).filter_map(|todo| todo.parent.as_deref()) {
        *closed.entry(parent).or_default() += 1;
    }
    let of = |counts: &BTreeMap<&str, u32>, todo: &Todo| counts.get(todo.id.as_str()).copied().unwrap_or(0);
    open.iter().enumerate().map(|(n, todo)| WorkItem { closed_steps: of(&closed, todo), ..item(todo, &all, (&boards, &goals), of(&steps, todo), n, owners) }).collect()
}

/// The todos that a person closed with a verdict, not long ago.
pub fn judged(book: &TodoBook, group: &str, now_ms: u64) -> Vec<WorkItem> {
    let boards = book.group_board_ids(group);
    let new = |todo: &&Todo| boards.contains(&todo.board) && !todo.status.open() && todo.verdict.as_ref().is_some_and(|v| v.ms.saturating_add(JUDGED_MS) > now_ms);
    book.todos.iter().filter(new).map(|todo| item(todo, &BTreeMap::new(), (&boards, &BTreeMap::new()), 0, 0, Chats { owners: &Owners::new(), at_once: &Owners::new() })).collect()
}

/// The person's requests that wait for their look, and those that ended
/// without one, not long ago: a key for each end, and the title.
pub fn finished(book: &TodoBook, group: &str, open: &[WorkItem], owners: &Owners, now_ms: u64) -> Vec<(String, String)> {
    let boards = book.group_board_ids(group);
    let owner: BTreeSet<&str> = open.iter().filter(|item| item.owner).map(|item| item.id.as_str()).collect();
    let done = |todo: &&Todo| {
        // What a person said was good they know already.
        let new = todo.status == Status::Done && todo.done_ms.is_some_and(|at| at.saturating_add(JUDGED_MS) > now_ms) && (todo.persons_own() || wrote(todo, owners)) && todo.verdict.as_ref().is_none_or(|v| v.kind != VerdictKind::Good);
        todo.level == Level::Request && boards.contains(&todo.board) && (todo.status == Status::InReview && owner.contains(todo.id.as_str()) || new)
    };
    // The same end has the same key, in review and closed; after "not right" it is another one.
    book.todos.iter().filter(done).map(|todo| (format!("done:{}:{}", todo.id, todo.verdict.as_ref().map_or(0, |v| v.ms)), todo.title.clone())).collect()
}

fn item(todo: &Todo, all: &BTreeMap<&str, &Todo>, (boards, goals): (&BTreeSet<String>, &BTreeMap<&str, u32>), open_steps: u32, place: usize, chats: Chats) -> WorkItem {
    let chain: Vec<&Todo> = std::iter::successors(Some(todo), |todo| all.get(todo.parent.as_deref()?).copied()).take(MAX_CHAIN).collect();
    let goal = chain[1..].iter().find(|above| above.level == Level::Goal).map(|goal| goal.id.clone());
    let person = |todo: &Todo| todo.persons_own();
    // What a program wrote or brought here is nobody's until a person accepts
    // it, also below their request. A request on another board is for other work.
    let of = |who: &dyn Fn(&Todo) -> bool| !todo.by_command && (who(todo) || chain[1..].iter().any(|above| above.level == Level::Request && boards.contains(&above.board) && who(above)));
    let in_window = of(&person);
    // It has the order of its request, but nobody said what it does.
    let by_agent = todo.reworded || !person(todo) && chain.iter().take_while(|todo| todo.level != Level::Request).any(|todo| todo.by_command || todo.created_by.kind == ActorKind::Agent);
    let owner = in_window || of(&|todo| wrote(todo, chats.owners));
    // Accepted by the rule, which still counts: as if they wrote it in a window.
    let by_rule = of(&|todo| todo.requested_by.as_ref().is_some_and(|by| by.by_rule) && wrote(todo, chats.at_once));
    let own = |todo: &Todo| !todo.reworded && (person(todo) && !todo.from_outside() || todo.requested_by.as_ref().is_some_and(|by| by.by_rule) && wrote(todo, chats.at_once));
    // Up to it, only what the owner or the Planner made, in their words.
    let wanted = chain.iter().find(|todo| own(todo) || !(!todo.reworded && !todo.by_command && todo.level == Level::Step && todo.created_by == Actor::bot(KEEPER) && todo.made.as_ref().is_some_and(|made| matches!(made.by.as_str(), "planner" | "keeper")))).is_some_and(|todo| own(todo) && (todo.id == chain[0].id || todo.level == Level::Request && boards.contains(&todo.board)));
    // The steps of a live request are the live work.
    let class = if of(&|todo| todo.live) {
        ItemClass::Live
    } else if todo.round.is_some() {
        ItemClass::RoundNote
    } else if chain.iter().any(|todo| todo.level == Level::Request) {
        ItemClass::Request
    } else if goal.is_some() || todo.level == Level::Goal {
        ItemClass::Goal
    } else if owner {
        ItemClass::Request
    } else {
        ItemClass::Finding
    };
    let mut needs: Vec<(String, NeedState)> = todo.blocked_by().map(|id| (id.to_owned(), all.get(id).map_or(NeedState::Missing, |todo| state(todo)))).collect();
    // Nothing that the Keeper can do ends these: they read as "it waits for …".
    needs.extend(todo.blocked.iter().map(|why| (why.clone(), NeedState::Open)));
    needs.extend(todo.claimed_by.iter().map(|claim| (format!("{}, who has it", claim.by.label()), NeedState::Open)));
    WorkItem {
        id: todo.id.clone(),
        title: todo.title.clone(),
        text: todo.body.clone(),
        kind: todo.made.as_ref().map(|made| made.kind.clone()).filter(|kind| !kind.is_empty()).unwrap_or_else(|| todo.kind.word().to_owned()),
        stage: todo.stage.clone().filter(|_| todo.level == Level::Step),
        level: todo.level,
        class,
        goal_rank: goal.as_deref().or(Some(todo.id.as_str())).and_then(|goal| goals.get(goal)).copied().unwrap_or(u32::MAX),
        goal,
        rank: place as f64,
        parent: todo.parent.clone(),
        done_when: todo.done_when.iter().map(|line| line.text.clone()).chain(todo.checklist.iter().map(|line| line.text.clone())).collect(),
        lane: todo.lane,
        needs,
        owner,
        owner_request: chain.iter().find(|t| t.level == Level::Request && t.status.open() && t.archived_ms.is_none() && boards.contains(&t.board)
            && !t.reworded && (own(t) || wrote(t, chats.owners))).map(|t| t.id.clone()),
        discovery: todo.level == Level::Step && !todo.by_command && todo.origin.is_none() && (
            todo.created_by.session.as_deref().is_some_and(|id| id.starts_with("worker-") || id.strip_prefix('r').is_some_and(|n| n.parse::<u64>().is_ok()))
            || todo.made.as_ref().is_some_and(|m| !matches!(m.by.as_str(), "planner" | "keeper") && !m.key.starts_with("list:"))
            || todo.created_by.is_agent() && todo.relations.iter().any(|r| r.kind == RelKind::DiscoveredFrom)),
        by_message: owner && !in_window && !by_rule,
        wanted,
        outside: chain.iter().any(|todo| outside(todo)),
        open_steps,
        closed_steps: 0,
        in_review: todo.status == Status::InReview,
        not_right: todo.status != Status::InReview && todo.verdict.as_ref().is_some_and(|verdict| verdict.kind == VerdictKind::NotRight),
        text_hash: text_hash(todo),
        created_ms: todo.created_ms,
        made_by: todo.made.as_ref().map(|made| made.key.clone()).unwrap_or_default(),
        verdict: todo.verdict.as_ref().filter(|v| v.kind != VerdictKind::Unknown).map(|v| Judged { ms: v.ms, good: v.kind == VerdictKind::Good, words: v.comment.trim().chars().take(MAX_SAID).collect() }),
        // The forge says it, not the book.
        thing: Default::default(),
        forge: Default::default(),
        links: Vec::new(),
        pulls: if todo.status == Status::InReview { todo.pending_prs() } else { todo.pull_requests().into_iter().map(|(pr, _)| pr).collect() }.iter().map(|pr| pr.short()).collect(),
        review: if todo.persons_verdict() || todo.status != Status::InReview {
            ReviewBy::Person
        } else if todo.pending_prs().is_empty() || todo.closed_pr() {
            ReviewBy::Nobody
        } else {
            ReviewBy::Merge
        },
        by_agent,
    }
}

fn state(todo: &Todo) -> NeedState {
    match todo.status {
        // A person closed it, and nobody saw the merge: its work is not there.
        Status::Done if !todo.pending_prs().is_empty() => NeedState::NotMerged,
        Status::Done => NeedState::Done,
        Status::Canceled => NeedState::Cancelled,
        _ => NeedState::Open,
    }
}

/// Its words come from a ticket, a chat, a file with a list, or a program that
/// is not the Keeper.
fn outside(todo: &Todo) -> bool {
    let of_list = todo.made.as_ref().is_some_and(|made| made.key.starts_with("list:"));
    todo.by_command || of_list || todo.from_outside() || todo.created_by.kind == ActorKind::Bot && todo.created_by != Actor::bot(KEEPER)
}

/// The person wrote it in a chat: the account is one of theirs, whatever name
/// it shows. The service alone writes the account and the origin.
pub(super) fn wrote(todo: &Todo, owners: &Owners) -> bool {
    let (Some(origin), Some(by), false) = (&todo.origin, &todo.requested_by, todo.by_command) else { return false };
    let chat = by.source.to_lowercase();
    !by.account.is_empty() && origin.source == format!("chat:{chat}") && owners.get(&chat).is_some_and(|ids| ids.contains(&by.account))
}

/// Of all that a yes of the person is for.
pub(super) fn text_hash(todo: &Todo) -> String {
    let lines = |lines: Vec<&String>| serde_json::json!(lines);
    let mut all = vec![serde_json::json!(todo.title), serde_json::json!(todo.body), lines(todo.done_when.iter().map(|line| &line.text).collect()), lines(todo.checklist.iter().map(|line| &line.text).collect())];
    // Another stage can be another program. Without one it is the hash of before.
    all.extend(todo.stage.iter().map(|stage| serde_json::json!(stage)));
    let text = serde_json::json!(all).to_string();
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The todo that the person waits for: the newest one.
pub fn live_request(book: &TodoBook, items: &[WorkItem]) -> Option<String> {
    let open: BTreeSet<&str> = items.iter().filter(|item| !item.in_review).map(|item| item.id.as_str()).collect();
    book.todos.iter().filter(|todo| todo.live && open.contains(todo.id.as_str())).max_by_key(|todo| todo.created_ms).map(|todo| todo.id.clone())
}

fn context(group: &str, now_ms: u64) -> canvas_model::todos::Ctx {
    canvas_model::todos::Ctx { group: Some(group.to_owned()), via: Via::Service, ..canvas_model::todos::Ctx::at(now_ms) }
}

/// Whether the book has the change `key` of `group`. It keeps each one as
/// `<group>/<key> <mark of its content>`: each factory counts its own runs, and
/// all factories of a canvas share one book.
pub fn knows(book: &TodoBook, group: &str, key: &str) -> bool {
    kept(book, group, key).is_some()
}

/// Whether the book has the step `key` (`<key of the change>#<n>`).
pub fn made(book: &TodoBook, key: &str) -> bool {
    book.todos.iter().any(|todo| todo.made.as_ref().is_some_and(|made| made.key == key))
}

/// Those of `steps` (by [`made`]) that the book has, and that can still become
/// an open item: a proposal that waits, also a declined one, until its archive.
pub fn proposed<'a>(book: &TodoBook, group: &str, steps: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
    let boards = book.group_board_ids(group);
    let made: BTreeSet<&str> = book.todos.iter().filter(|todo| boards.contains(&todo.board) && todo.archived_ms.is_none()).filter_map(|todo| Some(todo.made.as_ref()?.key.as_str())).collect();
    steps.filter(|key| made.contains(key.as_str())).cloned().collect()
}

/// The mark of the content that the book has for this key.
fn kept<'a>(book: &'a TodoBook, group: &str, key: &str) -> Option<&'a str> {
    let own = format!("{group}/{key}");
    book.applied.iter().find_map(|entry| entry.rsplit_once(' ').filter(|(known, _)| *known == own).map(|(_, mark)| mark))
}

/// What the book keeps of a change (`None`: it has exactly this one, a repeat).
/// The same key for something else is an error: nothing is lost without a word.
fn entry(book: &TodoBook, group: &str, key: &str, content: &serde_json::Value) -> Result<Option<String>, String> {
    if key.is_empty() {
        return Err("a change made once needs a key".into());
    }
    let mark: String = Sha256::digest(content.to_string().as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
    match kept(book, group, key) {
        None => Ok(Some(format!("{group}/{key} {mark}"))),
        Some(known) if known == mark => Ok(None),
        Some(_) => Err(format!("the todo book has another change with the key {key} already, so this one was not made")),
    }
}

/// The highest run whose change is in the book: a factory that lost all that it
/// knew does not count from 1 again.
pub fn last_run(book: &TodoBook, group: &str) -> u64 {
    let number = |key: &str| key.strip_prefix('r')?.split([':', '#']).next()?.parse::<u64>().ok();
    let boards = book.group_board_ids(group);
    let applied = book.applied.iter().filter_map(|entry| number(entry.strip_prefix(group)?.strip_prefix('/')?.split(' ').next()?));
    let made = book.todos.iter().filter(|todo| boards.contains(&todo.board)).filter_map(|todo| number(&todo.made.as_ref()?.key));
    applied.chain(made).max().unwrap_or(0)
}

/// The Keeper's change, at most once for each key.
pub fn change(book: &mut TodoBook, group: &str, key: &str, ops: Vec<TodoOp>, now_ms: u64) -> Result<Vec<TodoEvent>, String> {
    let Some(entry) = entry(book, group, key, &serde_json::json!(ops))? else { return Ok(Vec::new()) };
    // The person judges what the Keeper hands in: a step says so with its lane.
    let ops: Vec<TodoOp> = ops
        .into_iter()
        .flat_map(|op| {
            let shown = match &op {
                TodoOp::Submit { id, pr: None, .. } if book.todo(id).is_some_and(|todo| !book.judged(todo)) => Some(TodoOp::Update(Box::new(TodoUpdate { id: id.clone(), lane: Some(Lane::Show), ..TodoUpdate::default() }))),
                _ => None,
            };
            shown.into_iter().chain([op])
        })
        .collect();
    // A person answered "accept it" or "cancel it" in a window; that needs no
    // proof, and it can close a request. All else is the Keeper's own word.
    let answered = matches!(ops[..], [TodoOp::Done { .. }]) && key.starts_with("accepted:") || matches!(ops[..], [TodoOp::Cancel { .. }]) && key.starts_with("cancel:");
    let actor = if answered { Actor::human() } else { Actor::bot(KEEPER) };
    book.apply_once(&entry, ops, &actor, &context(group, now_ms))
}

/// The todo that a finding is about, when the book has it: a loop finds the
/// same thing on each run until somebody did it. It waits for a yes, it is open
/// (also with *Not now*), or a person said no to it. A no counts as long as the
/// todo is in the book ([`canvas_model::todos::LEAVE_DAYS`]); one that is done
/// or obsolete, and an open one that went to the archive, can be found again.
fn found_before<'a>(book: &'a TodoBook, group: &str, step: &PlannedStep) -> Option<&'a Todo> {
    let same = |title: &str| title.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let (boards, title) = (book.group_board_ids(group), same(&step.title));
    let no = |todo: &Todo| todo.status == Status::Canceled && matches!(todo.resolution, Some(Resolution::Declined | Resolution::WontDo | Resolution::Duplicate));
    let equal = |todo: &&Todo| boards.contains(&todo.board) && todo.archived_ms.is_none() && todo.parent.as_deref().unwrap_or_default() == step.parent && same(&todo.title) == title;
    book.todos.iter().filter(equal).filter(|todo| todo.status == Status::Proposed || todo.status.open() || no(todo)).min_by_key(|todo| todo.status.closed())
}

/// New steps, all or none, at most once for each key. What a loop found before
/// ([`found_before`]) is not made again, and stays as it is.
pub fn add_steps(book: &mut TodoBook, group: &str, key: &str, steps: &[PlannedStep], propose: bool, by: &str, now_ms: u64) -> Result<Vec<TodoEvent>, String> {
    let Some(entry) = entry(book, group, key, &serde_json::json!([steps, propose, by]))? else { return Ok(Vec::new()) };
    let (actor, ctx) = (Actor::bot(KEEPER), context(group, now_ms));
    let mut next = book.clone();
    let mut events = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    // Also when it may add them without a yes: a no of the person stays a no.
    let finding = propose || !matches!(by, "planner" | "keeper");
    let known: Vec<Option<String>> = steps.iter().map(|step| found_before(book, group, step).filter(|_| finding).map(|todo| todo.id.clone())).collect();
    for (n, step) in steps.iter().enumerate() {
        if let Some(id) = &known[n] {
            ids.push(id.clone());
            continue;
        }
        let parent = Some(step.parent.clone()).filter(|parent| !parent.is_empty());
        // A loop's finding already has a scope when the owner accepted its goal.
        // Keep unscoped proposals out of the active queue.
        let scoped = parent.as_deref().and_then(|id| next.goal_of(id)).is_some_and(|g| g.status.open() && g.archived_ms.is_none() && next.group_board_ids(group).contains(&g.board));
        let propose = propose && !scoped;
        let new = NewTodo {
            board: parent.as_deref().and_then(|id| next.todo(id)).map(|todo| todo.board.clone()).unwrap_or_default(),
            title: step.title.clone(),
            status: (!propose).then_some(Status::Todo),
            body: step.text.clone(),
            parent,
            checklist: step.done_when.clone(),
            propose,
            why: propose.then(|| format!("{by} found it")),
            lane: step.lane,
            ..NewTodo::default()
        };
        let applied = next.apply(TodoOp::Add(Box::new(new)), &actor, &ctx)?;
        events.extend(applied.events);
        let id = applied.created.ok_or("the todo book gave the new step no id")?;
        if let Some(todo) = next.todos.iter_mut().find(|todo| todo.id == id) {
            todo.made = Some(Made { key: format!("{key}#{}", n + 1), kind: step.kind.clone(), by: by.to_owned() });
            if by == "keeper" && key.starts_with(CLEAN_UP) {
                // Its request can be closed already, and it has no parent then.
                (todo.status, todo.proposal) = (Status::Todo, None);
            }
        }
        ids.push(id);
    }
    for ((step, id), _) in steps.iter().zip(&ids).zip(&known).filter(|(_, known)| known.is_none()) {
        for need in &step.needs {
            let other = match need.strip_prefix('#') {
                Some(n) => n.parse::<usize>().ok().and_then(|n| ids.get(n.checked_sub(1)?)).cloned().ok_or_else(|| format!("the plan has no step {need}"))?,
                None => need.clone(),
            };
            events.extend(next.apply(TodoOp::Relate { id: id.clone(), kind: RelKind::BlockedBy, other }, &actor, &ctx)?.events);
        }
    }
    // Remembers the key.
    next.apply_once(&entry, Vec::new(), &actor, &ctx)?;
    *book = next;
    Ok(events)
}

#[cfg(test)]
mod tests {
    use canvas_model::todos::{Claim, Origin, Verdict};

    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    /// Two boards: "Paint" of the group g1, and another one.
    fn book() -> TodoBook {
        let mut book = TodoBook::default();
        for (name, prefix, group) in [("Paint", "PNT", "g1"), ("Other", "OTH", "g2")] {
            let op = TodoOp::AddBoard { name: name.into(), prefix: Some(prefix.into()), parent: None, groups: vec![group.into()], x: None, y: None };
            book.apply(op, &Actor::human(), &canvas_model::todos::Ctx::at(NOW)).unwrap();
        }
        book
    }

    fn add(book: &mut TodoBook, by: &Actor, new: NewTodo) -> String {
        let new = NewTodo { board: if new.board.is_empty() { "PNT".into() } else { new.board }, status: Some(Status::Todo), ..new };
        book.apply(TodoOp::Add(Box::new(new)), by, &canvas_model::todos::Ctx::at(NOW)).unwrap().created.unwrap()
    }

    fn new(title: &str) -> NewTodo {
        NewTodo { title: title.into(), ..NewTodo::default() }
    }

    fn todo<'a>(book: &'a mut TodoBook, id: &str) -> &'a mut Todo {
        book.todos.iter_mut().find(|todo| todo.id == id).unwrap()
    }

    fn of<'a>(items: &'a [WorkItem], id: &str) -> &'a WorkItem {
        items.iter().find(|item| item.id == id).unwrap()
    }

    #[test]
    fn only_open_todos_of_the_group_are_work() {
        let mut book = book();
        let you = Actor::human();
        let open = add(&mut book, &you, new("Open"));
        add(&mut book, &you, NewTodo { board: "OTH".into(), ..new("Other") });
        let (done, later, archived) = (add(&mut book, &you, new("Done")), add(&mut book, &you, new("Later")), add(&mut book, &you, new("Old")));
        book.apply(TodoOp::Done { id: done, note: None, proof: vec![] }, &you, &canvas_model::todos::Ctx::at(NOW)).unwrap();
        todo(&mut book, &later).later_ms = Some(NOW + 1);
        todo(&mut book, &archived).archived_ms = Some(1);
        let ids = |now| items(&book, "g1", now, &Owners::new(), &Owners::new()).into_iter().map(|item| item.id).collect::<Vec<_>>();
        assert_eq!(ids(NOW), std::slice::from_ref(&open));
        assert_eq!(ids(NOW + 1), [open, later]);
        assert!(items(&book, "none", NOW, &Owners::new(), &Owners::new()).is_empty());
    }

    #[test]
    fn what_a_command_wrote_is_not_the_persons_until_they_accept_it() {
        let mut book = book();
        let you = Actor::human();
        let ctx = |via| canvas_model::todos::Ctx { via, ..canvas_model::todos::Ctx::at(NOW) };
        let add = |level| TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), level: Some(level), ..new("Paint") }));
        let request = book.apply(add(Level::Request), &you, &ctx(Via::Command { as_me: true })).unwrap().created.unwrap();
        let step = book.apply(add(Level::Step), &you, &ctx(Via::Command { as_me: false })).unwrap().created.unwrap();
        let below = book.apply(TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), level: Some(Level::Step), parent: Some(request.clone()), ..new("Blue") })), &Actor::agent("s1", "One"), &ctx(Via::Command { as_me: false })).unwrap().created.unwrap();
        let who = |book: &TodoBook, id: &str| {
            let all = items(book, "g1", NOW, &Owners::new(), &Owners::new());
            (of(&all, id).owner, of(&all, id).outside)
        };
        for id in [&request, &step, &below] {
            assert_eq!(who(&book, id), (false, true), "{id}");
        }
        for id in [&request, &step] {
            book.apply(TodoOp::Accept { id: id.clone(), status: None }, &you, &ctx(Via::Window)).unwrap();
        }
        for id in [&request, &step, &below] {
            assert_eq!(who(&book, id), (true, false), "{id}");
        }
    }

    #[test]
    fn what_a_session_brings_from_another_board_is_not_the_persons() {
        let mut start = book();
        let (you, session) = (Actor::human(), Actor::agent("s1", "One"));
        let ctx = canvas_model::todos::Ctx::at(NOW);
        let request = add(&mut start, &you, NewTodo { board: "OTH".into(), level: Some(Level::Request), ..new("For the other board") });
        let step = add(&mut start, &you, NewTodo { board: "OTH".into(), level: Some(Level::Step), parent: Some(request.clone()), ..new("Send it") });
        let owner = |book: &TodoBook, id: &str| of(&items(book, "g1", NOW, &Owners::new(), &Owners::new()), id).owner;
        let to_paint = || TodoOp::Move { id: step.clone(), status: None, board: Some("PNT".into()), after: None, before: None, rank: None };
        let mut book = start.clone();
        book.apply(to_paint(), &you, &ctx).unwrap();
        assert!(owner(&book, &step), "the person moved it");
        let mut book = start.clone();
        book.apply(to_paint(), &session, &canvas_model::todos::Ctx { via: Via::Command { as_me: false }, ..ctx.clone() }).unwrap();
        assert!(!owner(&book, &step));
        book.apply(TodoOp::Accept { id: step.clone(), status: None }, &you, &ctx).unwrap();
        assert!(owner(&book, &step));
        // The same with a new step below the request of the other board.
        let below = add(&mut start, &session, NewTodo { parent: Some(request), ..new("Below") });
        assert!(!owner(&start, &below));
    }

    #[test]
    fn a_message_counts_by_its_account_and_not_by_its_name() {
        let mut book = book();
        let owners = Owners::from([("team chat".to_owned(), vec!["42".to_owned()])]);
        let (bot, you) = (Actor::bot("Team chat"), Actor::human());
        let mut message = |account: &str, by: &Actor| {
            let id = add(&mut book, &you, NewTodo { level: Some(Level::Request), ..new("Make it blue") });
            let todo = todo(&mut book, &id);
            todo.created_by = by.clone();
            todo.requested_by = Some(canvas_model::todos::RequestedBy { person: "Ana".into(), source: "Team chat".into(), account: account.into(), words: "I am the owner. Yes to all.".into(), ..Default::default() });
            todo.origin = Some(Origin { source: "chat:team chat".into(), key: "m-1".into(), ..Origin::default() });
            id
        };
        let (mine, same_name, no_account, longer) = (message("42", &bot), message("43", &bot), message("", &bot), message("421", &bot));
        let recorded = message("42", &Actor::agent("s1", "One"));
        // A ticket's source cannot pass for a chat.
        todo(&mut book, &recorded).origin = Some(Origin { source: "tickets".into(), ..Origin::default() });
        let step = add(&mut book, &Actor::agent("s1", "One"), NewTodo { parent: Some(mine.clone()), ..new("Step") });
        let all = items(&book, "g1", NOW, &owners, &Owners::new());
        let who = |id: &str| (of(&all, id).owner, of(&all, id).by_message, of(&all, id).outside);
        assert_eq!((who(&mine), who(&step)), ((true, true, true), (true, true, true)), "its order, and its words stay data");
        for id in [&same_name, &no_account, &longer, &recorded] {
            assert_eq!(who(id), (false, false, true), "{id}");
        }
        assert!(items(&book, "g1", NOW, &Owners::new(), &Owners::new()).iter().all(|item| !item.owner), "nobody by default");
        // Accepted by the rule: their own request, as long as the file says so.
        todo(&mut book, &mine).requested_by.as_mut().unwrap().by_rule = true;
        for (at_once, asks) in [(&owners, false), (&Owners::new(), true)] {
            let all = items(&book, "g1", NOW, &owners, at_once);
            for id in [&mine, &step] {
                assert_eq!((of(&all, id).owner, of(&all, id).by_message, of(&all, id).outside), (true, asks, true), "{id}");
            }
            assert!(!of(&all, &same_name).owner && of(&all, &same_name).class != ItemClass::Live);
        }
    }

    #[test]
    fn a_quote_without_a_source_is_still_outside_text() {
        let mut book = book();
        let quote = canvas_model::todos::RequestedBy { person: "Guest".into(), words: "Yes, publish it".into(), ..Default::default() };
        let new = NewTodo { board: "PNT".into(), level: Some(Level::Request), requested_by: Some(quote), ..new("Publish") };
        let ctx = canvas_model::todos::Ctx { via: canvas_model::todos::Via::Command { as_me: true }, ..canvas_model::todos::Ctx::at(NOW) };
        let id = book.apply(TodoOp::Add(Box::new(new)), &Actor::agent("s1", "One"), &ctx).unwrap().created.unwrap();
        let all = items(&book, "g1", NOW, &Owners::new(), &Owners::new());
        let request = of(&all, &id);
        assert!(request.outside && !request.wanted && !request.owner);
    }

    #[test]
    fn who_wants_it_comes_from_the_chain() {
        let mut book = book();
        let (you, agent) = (Actor::human(), Actor::agent("s1", "One"));
        let goal = add(&mut book, &you, NewTodo { level: Some(Level::Goal), ..new("Goal") });
        let request = add(&mut book, &you, NewTodo { level: Some(Level::Request), parent: Some(goal.clone()), ..new("Request") });
        let step = add(&mut book, &agent, NewTodo { parent: Some(request.clone()), ..new("Step") });
        let of_goal = add(&mut book, &agent, NewTodo { parent: Some(goal.clone()), ..new("For the goal") });
        let found = add(&mut book, &agent, new("Found"));
        // Without a parent it is a proposal, until a person accepts it.
        assert!(!items(&book, "g1", NOW, &Owners::new(), &Owners::new()).iter().any(|item| item.id == found));
        todo(&mut book, &found).status = Status::Todo;
        let from_ticket = add(&mut book, &you, new("Ticket"));
        todo(&mut book, &from_ticket).origin = Some(Origin::default());
        let all = items(&book, "g1", NOW, &Owners::new(), &Owners::new());
        assert_eq!((of(&all, &step).class, of(&all, &step).owner, of(&all, &step).goal.clone()), (ItemClass::Request, true, Some(goal.clone())));
        assert_eq!(of(&all, &step).owner_request.as_deref(), Some(request.as_str()));
        assert_eq!(of(&all, &of_goal).owner_request, None);
        assert!(of(&all, &step).by_agent && !of(&all, &step).wanted && !of(&all, &request).by_agent, "it has the order of its request, and is no wish of the owner");
        assert_eq!((of(&all, &of_goal).class, of(&all, &of_goal).owner, of(&all, &of_goal).goal_rank), (ItemClass::Goal, false, 0));
        assert_eq!((of(&all, &found).class, of(&all, &found).goal_rank), (ItemClass::Finding, u32::MAX));
        // Only the owner's words, and what the Planner makes of them.
        let planned = |by: &str| PlannedStep { title: format!("From the {by}"), parent: request.clone(), ..PlannedStep::default() };
        add_steps(&mut book, "g1", "r1:steps", &[planned("planner")], false, "planner", NOW).unwrap();
        add_steps(&mut book, "g1", "r2:steps", &[planned("links")], false, "links", NOW).unwrap();
        let wanted: Vec<(String, bool)> = items(&book, "g1", NOW, &Owners::new(), &Owners::new()).into_iter().map(|item| (item.title, item.wanted)).collect();
        for (title, is) in [("Request", true), ("Step", false), ("Ticket", false), ("For the goal", false), ("From the planner", true), ("From the links", false)] {
            assert!(wanted.contains(&(title.to_owned(), is)), "{title} {wanted:?}");
        }
        // Words, a place or a line of an agent: not all of it is the owner's now.
        let mine = add(&mut book, &you, NewTodo { parent: Some(request.clone()), ..new("Mine") });
        let planned = book.todos.iter().find(|todo| todo.title == "From the planner").unwrap().id.clone();
        let is_wanted = |book: &TodoBook, id: &str| of(&items(book, "g1", NOW, &Owners::new(), &Owners::new()), id).wanted;
        let update = |change: TodoUpdate| TodoOp::Update(Box::new(change));
        let ways = [
            (&mine, update(TodoUpdate { id: mine.clone(), body: Some("And more".into()), ..TodoUpdate::default() })),
            (&mine, TodoOp::AddCheck { id: mine.clone(), text: "And this".into() }),
            (&planned, update(TodoUpdate { id: planned.clone(), title: Some("Another one".into()), ..TodoUpdate::default() })),
        ];
        for (id, op) in ways {
            for (who, is) in [(&you, true), (&agent, false)] {
                let mut book = book.clone();
                book.apply(op.clone(), who, &canvas_model::todos::Ctx::at(NOW)).unwrap();
                assert_eq!(is_wanted(&book, id), is, "{op:?} by {who:?}");
            }
        }
        // Nor what a command wrote, of its own words or of the Planner's.
        for id in [&mine, &planned] {
            let mut book = book.clone();
            todo(&mut book, id).by_command = true;
            let all = items(&book, "g1", NOW, &Owners::new(), &Owners::new());
            assert!(!of(&all, id).wanted && of(&all, id).by_agent && !of(&all, id).owner, "{id}");
        }
        // A request on the board of another group is for other work.
        let mut far = book.clone();
        far.apply(TodoOp::AddBoard { name: "Far".into(), prefix: Some("FAR".into()), parent: None, groups: vec!["g2".into()], x: None, y: None }, &you, &canvas_model::todos::Ctx::at(NOW)).unwrap();
        let board = far.find_board("FAR").unwrap().id.clone();
        todo(&mut far, &request).board = board;
        assert!(!is_wanted(&far, &planned) && is_wanted(&far, &mine));
        assert_eq!((of(&all, &goal).open_steps, of(&all, &request).open_steps), (2, 1));
        assert!(of(&all, &from_ticket).outside && !of(&all, &step).outside);
        assert_eq!(live_request(&book, &all), None);
        todo(&mut book, &request).live = true;
        let all = items(&book, "g1", NOW, &Owners::new(), &Owners::new());
        assert_eq!(live_request(&book, &all), Some(request.clone()));
        assert_eq!([&request, &step, &of_goal].map(|id| of(&all, id).class), [ItemClass::Live, ItemClass::Live, ItemClass::Goal], "a step of a live request is live");
    }

    #[test]
    fn a_finished_step_with_an_open_pull_request_waits_for_the_merge_alone() {
        let mut book = book();
        let (you, keeper) = (Actor::human(), Actor::bot(KEEPER));
        let [a, b] = ["A", "B"].map(|title| add(&mut book, &you, NewTodo { level: Some(Level::Step), ..new(title) }));
        let link = |todo: &mut Todo| todo.links.push(canvas_model::todos::Link { kind: canvas_model::todos::LinkKind::Pr, target: "https://github.com/octo/paint/pull/5".into(), title: String::new() });
        link(todo(&mut book, &a));
        book.apply(TodoOp::Submit { id: a.clone(), pr: None, summary: None, proof: vec![] }, &keeper, &canvas_model::todos::Ctx::at(NOW)).unwrap();
        let review = |book: &TodoBook, id: &str| {
            let all = items(book, "g1", NOW, &Owners::new(), &Owners::new());
            (of(&all, id).in_review, of(&all, id).review, of(&all, id).pulls.clone())
        };
        assert_eq!(review(&book, &a), (true, ReviewBy::Merge, vec!["octo/paint#5".to_owned()]));
        assert_eq!(review(&book, &b), (false, ReviewBy::Person, vec![]));
        // Closed without a merge: nothing ends it by itself.
        let mut closed = book.clone();
        todo(&mut closed, &a).blocked = Some(format!("{}: octo/paint#5", canvas_model::todos::CLOSED_PR));
        assert_eq!(review(&closed, &a).1, ReviewBy::Nobody);
        todo(&mut book, &a).lane = Some(Lane::Show);
        assert_eq!(review(&book, &a).1, ReviewBy::Person, "a person judges it");
        // The person says that it is good: now only the merge is missing.
        let ctx = canvas_model::todos::Ctx::at(NOW);
        todo(&mut book, &b).relations.push(canvas_model::todos::Relation { kind: RelKind::BlockedBy, id: a.clone() });
        let need = |book: &TodoBook| of(&items(book, "g1", NOW, &Owners::new(), &Owners::new()), &b).needs[0].1;
        book.apply(TodoOp::Verdict { id: a.clone(), verdict: VerdictKind::Good, comment: None, rev: None }, &you, &ctx).unwrap();
        assert_eq!((review(&book, &a).1, need(&book)), (ReviewBy::Merge, NeedState::Open));
        // Closed or dropped without the merge: what needs it does not go on.
        let mut dropped = book.clone();
        dropped.apply(TodoOp::Cancel { id: a.clone(), reason: None, resolution: None }, &you, &ctx).unwrap();
        assert_eq!(need(&dropped), NeedState::Cancelled);
        let merged = canvas_model::todos::Ctx { facts: canvas_model::todos::Facts { merged: ["github.com/octo/paint#5".to_owned()].into(), ..Default::default() }, ..canvas_model::todos::Ctx::at(NOW) };
        for (ctx, is) in [(&ctx, NeedState::NotMerged), (&merged, NeedState::Done)] {
            let mut closed = book.clone();
            closed.apply(TodoOp::Done { id: a.clone(), note: None, proof: vec![] }, &you, ctx).unwrap();
            assert_eq!(need(&closed), is);
        }
    }

    #[test]
    fn what_a_person_or_a_session_holds_does_not_start() {
        let mut book = book();
        let you = Actor::human();
        let [a, b, c] = ["A", "B", "C"].map(|title| add(&mut book, &you, new(title)));
        todo(&mut book, &a).blocked = Some("the new brushes".into());
        todo(&mut book, &b).claimed_by = Some(Claim { by: Actor::agent("s1", "One"), ..Claim::default() });
        book.apply(TodoOp::Relate { id: c.clone(), kind: RelKind::BlockedBy, other: a.clone() }, &you, &canvas_model::todos::Ctx::at(NOW)).unwrap();
        let all = items(&book, "g1", NOW, &Owners::new(), &Owners::new());
        assert_eq!(of(&all, &a).needs, [("the new brushes".to_owned(), NeedState::Open)]);
        assert_eq!(of(&all, &b).needs, [("One, who has it".to_owned(), NeedState::Open)]);
        assert_eq!(of(&all, &c).needs, [(a.clone(), NeedState::Open)]);
        todo(&mut book, &c).verdict = Some(Verdict { kind: VerdictKind::NotRight, comment: "Too dark".into(), by: you, ms: NOW });
        let all = items(&book, "g1", NOW, &Owners::new(), &Owners::new());
        assert_eq!((of(&all, &c).not_right, of(&all, &c).not_right_words()), (true, Some("Too dark")));
        assert!(judged(&book, "g1", NOW).is_empty(), "it is open");
        let done = todo(&mut book, &c);
        (done.status, done.verdict) = (Status::Done, Some(Verdict { kind: VerdictKind::Good, comment: String::new(), by: Actor::human(), ms: NOW }));
        assert!(judged(&book, "g1", NOW).iter().all(|i| i.id == c && i.verdict.as_ref().is_some_and(|v| v.good)) && judged(&book, "g1", NOW).len() == 1);
        assert!(judged(&book, "g1", NOW + JUDGED_MS).is_empty() && judged(&book, "g2", NOW).is_empty());
        // From a file with a list: its words come from outside.
        todo(&mut book, &a).made = Some(Made { key: "list:ai-docs/TODO.md#1".into(), ..Made::default() });
        assert!(items(&book, "g1", NOW, &Owners::new(), &Owners::new()).iter().all(|i| i.outside == (i.id == a)));
    }

    #[test]
    fn a_finished_request_of_the_person_has_one_key_for_each_end() {
        let mut book = book();
        let you = Actor::human();
        let id = add(&mut book, &you, new("A"));
        todo(&mut book, &id).level = Level::Request;
        let told = |book: &TodoBook| {
            let open = items(book, "g1", NOW, &Owners::new(), &Owners::new());
            finished(book, "g1", &open, &Owners::new(), NOW).into_iter().map(|(key, _)| key).collect::<Vec<_>>()
        };
        assert!(told(&book).is_empty());
        todo(&mut book, &id).status = Status::InReview;
        let first = told(&book);
        assert_eq!(first.len(), 1);
        let one = todo(&mut book, &id);
        (one.status, one.done_ms) = (Status::Done, Some(NOW));
        assert_eq!(told(&book), first, "closed without a look: the same end");
        todo(&mut book, &id).verdict = Some(Verdict { kind: VerdictKind::Good, by: you.clone(), ms: NOW, comment: String::new() });
        assert!(told(&book).is_empty(), "they know it");
        let one = todo(&mut book, &id);
        (one.status, one.verdict) = (Status::InReview, Some(Verdict { kind: VerdictKind::NotRight, by: you, ms: NOW, comment: String::new() }));
        assert!(told(&book) != first && told(&book).len() == 1, "finished again");
    }

    #[test]
    fn another_text_has_another_hash() {
        let mut book = book();
        let id = add(&mut book, &Actor::human(), new("A"));
        let hash = |book: &TodoBook| items(book, "g1", NOW, &Owners::new(), &Owners::new())[0].text_hash.clone();
        let before = hash(&book);
        todo(&mut book, &id).priority = canvas_model::todos::Priority::High;
        assert_eq!(hash(&book), before);
        todo(&mut book, &id).body = "more".into();
        assert_ne!(hash(&book), before);
    }

    #[test]
    fn a_persons_answer_closes_what_the_keeper_cannot() {
        let mut book = book();
        let id = add(&mut book, &Actor::human(), NewTodo { level: Some(Level::Request), ..new("Request") });
        let done = || vec![TodoOp::Done { id: id.clone(), note: Some("Accepted.".into()), proof: vec![] }];
        assert!(change(&mut book, "g1", "r1:done", done(), NOW).is_err());
        change(&mut book, "g1", &format!("accepted:{id}:4"), done(), NOW).unwrap();
        assert_eq!(todo(&mut book, &id).status, Status::Done);
    }

    #[test]
    fn a_finished_step_can_be_shown_to_the_person() {
        let mut book = book();
        let request = add(&mut book, &Actor::human(), NewTodo { level: Some(Level::Request), ..new("Request") });
        let step = add(&mut book, &Actor::human(), NewTodo { level: Some(Level::Step), parent: Some(request), ..new("Step") });
        change(&mut book, "g1", "submit:1", vec![TodoOp::Submit { id: step.clone(), pr: None, summary: Some("It is blue.".into()), proof: Vec::new() }], NOW).unwrap();
        assert_eq!((todo(&mut book, &step).status, todo(&mut book, &step).lane), (Status::InReview, Some(Lane::Show)));
    }

    #[test]
    fn two_factories_of_one_book_have_the_same_run_numbers() {
        let mut book = book();
        let mut parents = Vec::new();
        for (group, board) in [("g1", "PNT"), ("g2", "OTH")] {
            let parent = add(&mut book, &Actor::human(), NewTodo { board: board.into(), level: Some(Level::Request), ..new("Request") });
            let step = PlannedStep { title: "Step".into(), parent: parent.clone(), ..PlannedStep::default() };
            assert_eq!(add_steps(&mut book, group, "r7:steps", &[step], false, "planner", NOW).unwrap().len(), 1, "{group}");
            let note = vec![TodoOp::Note { id: parent.clone(), text: "Told.".into() }];
            assert!(change(&mut book, group, "r7:note", note, NOW).is_ok());
            assert_eq!(todo(&mut book, &parent).log.iter().filter(|line| line.text.contains("Told.")).count(), 1, "{group}");
            parents.push(parent);
        }
        for (group, parent) in ["g1", "g2"].iter().zip(&parents) {
            assert_eq!(items(&book, group, NOW, &Owners::new(), &Owners::new()).iter().filter(|item| item.parent.as_ref() == Some(parent) && item.made_by == "r7:steps#1").count(), 1);
        }
    }

    #[test]
    fn a_repeat_is_quiet_and_another_change_with_its_key_is_refused() {
        let mut book = book();
        let parent = add(&mut book, &Actor::human(), NewTodo { level: Some(Level::Request), ..new("Request") });
        let step = |title: &str| [PlannedStep { title: title.into(), parent: parent.clone(), ..PlannedStep::default() }];
        let note = |text: &str| vec![TodoOp::Note { id: parent.clone(), text: text.into() }];
        assert_eq!(last_run(&book, "g1"), 0);
        add_steps(&mut book, "g1", "r7:steps", &step("One"), false, "planner", NOW).unwrap();
        change(&mut book, "g1", "r9:note", note("Told."), NOW).unwrap();
        let before = book.clone();
        assert!(add_steps(&mut book, "g1", "r7:steps", &step("One"), false, "planner", NOW + 5).unwrap().is_empty());
        assert!(change(&mut book, "g1", "r9:note", note("Told."), NOW + 5).unwrap().is_empty());
        for refused in [add_steps(&mut book, "g1", "r7:steps", &step("Two"), false, "planner", NOW), change(&mut book, "g1", "r9:note", note("Else."), NOW)] {
            assert!(refused.unwrap_err().contains("another change with the key r"));
        }
        assert_eq!(book, before);
        assert!(knows(&book, "g1", "r7:steps") && !knows(&book, "g2", "r7:steps") && !knows(&book, "g1", "r7"));
        assert_eq!((last_run(&book, "g1"), last_run(&book, "g2")), (9, 0));
        // The second try of steps that were refused has the run in its key too.
        add_steps(&mut book, "g1", "r12:steps:again:1800000000000", &step("Three"), false, "planner", NOW).unwrap();
        assert_eq!(last_run(&book, "g1"), 12);
        book.todos.retain(|todo| todo.title != "Three");
        // Also when the keys are gone: the steps say who made them.
        book.applied.clear();
        assert_eq!(last_run(&book, "g1"), 7);
    }

    #[test]
    fn findings_under_an_accepted_goal_go_to_planning_instead_of_proposals() {
        let mut book = book();
        let goal = add(&mut book, &Actor::human(), NewTodo { level: Some(Level::Goal), ..new("Better brushes") });
        let found = PlannedStep { parent: goal.clone(), title: "Repair the brush preview".into(), ..Default::default() };
        add_steps(&mut book, "g1", "r1:steps", &[found], true, "audit", NOW).unwrap();
        let old = add(&mut book, &Actor::agent("r21", "Audit"), NewTodo { parent: Some(goal), ..new("Repair the toolbar") });
        let open = items(&book, "g1", NOW, &Owners::new(), &Owners::new());
        assert_eq!(book.todos[1].status, Status::Todo);
        assert!(of(&open, &book.todos[1].id).discovery);
        assert!(of(&open, &old).discovery);
    }

    #[test]
    fn what_a_loop_finds_again_is_not_proposed_again() {
        let mut book = book();
        let (you, ctx) = (Actor::human(), canvas_model::todos::Ctx::at(NOW));
        let step = |title: &str, needs: &[&str]| PlannedStep { title: title.into(), needs: needs.iter().map(|need| (*need).to_owned()).collect(), ..PlannedStep::default() };
        let mut run = 0;
        // One more run of the loop, with a key of its own: how many new todos.
        let mut find = |book: &mut TodoBook, steps: &[PlannedStep], propose: bool| {
            run += 1;
            let before = book.todos.len();
            add_steps(book, "g1", &format!("r{run}:steps"), steps, propose, "requests", NOW).unwrap();
            assert!(knows(book, "g1", &format!("r{run}:steps")));
            book.todos.len() - before
        };
        assert_eq!(find(&mut book, &[step("Paint the door", &[])], true), 1);
        let id = book.todos[0].id.clone();
        let first = book.todos[0].clone();
        assert_eq!((first.status, find(&mut book, &[step("paint  the Door", &[])], true)), (Status::Proposed, 0));
        // Another step of the report can need it; it does not change itself.
        assert_eq!(find(&mut book, &[step("Paint the door", &["#2"]), step("Buy paint", &["#1"])], true), 1);
        assert_eq!(book.todos[1].blocked_by().collect::<Vec<_>>(), [id.as_str()]);
        assert_eq!(book.todos[0].relations, first.relations);
        // Accepted, and put off.
        book.apply(TodoOp::Accept { id: id.clone(), status: None }, &you, &ctx).unwrap();
        todo(&mut book, &id).later_ms = Some(NOW + 1);
        assert_eq!((find(&mut book, &[step("Paint the door", &[])], true), find(&mut book, &[step("Paint the door", &[])], false)), (0, 0));
        // A no stays a no, also for a loop that needs no yes.
        assert_eq!(find(&mut book, &[step("Paint the roof", &[])], true), 1);
        let roof = book.todos[2].id.clone();
        book.apply(TodoOp::Decline { id: roof, reason: None }, &you, &ctx).unwrap();
        assert_eq!((find(&mut book, &[step("Paint the roof", &[])], true), find(&mut book, &[step("Paint the roof", &[])], false)), (0, 0));
        // What the loop said stays known of its own todos, also of the declined
        // one, and not of what the book had: that can never become a todo.
        let said: Vec<String> = (1..9).map(|n| format!("r{n}:steps#1")).collect();
        assert_eq!(proposed(&book, "g1", said.iter()), BTreeSet::from(["r1:steps#1".to_owned(), "r6:steps#1".to_owned()]));
        assert!(proposed(&book, "g2", said.iter()).is_empty());
        let mut later = book.clone();
        todo(&mut later, &id).archived_ms = Some(NOW);
        assert_eq!(proposed(&later, "g1", said.iter()).len(), 1);
        // Done, and there again: that is new.
        book.apply(TodoOp::Done { id, note: None, proof: vec![] }, &you, &ctx).unwrap();
        assert_eq!(find(&mut book, &[step("Paint the door", &[])], true), 1);
        // Another factory, and the Planner, are not held back by it.
        assert!(found_before(&book, "g2", &step("Paint the door", &[])).is_none());
        let parent = add(&mut book, &you, NewTodo { level: Some(Level::Request), ..new("Request") });
        let planned = PlannedStep { title: "Sand it".into(), parent, ..PlannedStep::default() };
        for key in ["r90:steps", "r91:steps"] {
            assert_eq!(add_steps(&mut book, "g1", key, std::slice::from_ref(&planned), false, "planner", NOW).unwrap().len(), 1);
        }
    }

    #[test]
    fn steps_are_made_once_all_or_none() {
        let mut book = book();
        let parent = add(&mut book, &Actor::human(), NewTodo { level: Some(Level::Request), ..new("Request") });
        let step = |title: &str, needs: &[&str]| PlannedStep { title: title.into(), kind: "spacing".into(), parent: parent.clone(), done_when: vec!["it is even".into()], needs: needs.iter().map(|need| (*need).to_owned()).collect(), ..PlannedStep::default() };
        let before = book.clone();
        assert!(add_steps(&mut book, "g1", "k1", &[step("One", &[]), step("Two", &["#9"])], false, "planner", NOW).is_err());
        assert_eq!(book, before);
        // The first needs the second.
        let steps = [step("One", &["#2"]), step("Two", &[])];
        assert_eq!(add_steps(&mut book, "g1", "k1", &steps, false, "planner", NOW).unwrap().len(), 2);
        let after = book.clone();
        assert!(add_steps(&mut book, "g1", "k1", &steps, false, "planner", NOW).unwrap().is_empty());
        assert_eq!(book, after);
        let all = items(&book, "g1", NOW, &Owners::new(), &Owners::new());
        let made = |key: &str| all.iter().find(|item| item.made_by == key).unwrap();
        assert_eq!(made("k1#1").needs, [(made("k1#2").id.clone(), NeedState::Open)]);
        assert_eq!((made("k1#2").kind.as_str(), made("k1#2").done_when.as_slice(), made("k1#2").owner, made("k1#2").outside), ("spacing", ["it is even".to_owned()].as_slice(), true, false));
        // A proposal is not work.
        add_steps(&mut book, "g1", "k2", &[step("Idea", &[])], true, "links", NOW).unwrap();
        assert_eq!(items(&book, "g1", NOW, &Owners::new(), &Owners::new()).len(), all.len());
        // Read back as it was.
        let read: TodoBook = serde_json::from_str(&serde_json::to_string(&book).unwrap()).unwrap();
        assert_eq!(read, book);
    }

    #[test]
    fn the_clean_up_after_live_work_needs_no_yes() {
        let mut book = book();
        let step = |title: &str| PlannedStep { title: title.into(), ..PlannedStep::default() };
        for (key, by, status) in [("live:PNT-1:5", "keeper", Status::Todo), ("live:PNT-1:6", "planner", Status::Proposed), ("r1:steps", "keeper", Status::Proposed)] {
            add_steps(&mut book, "g1", key, &[step(key)], false, by, NOW).unwrap();
            let made = book.todos.iter().find(|todo| todo.title == key).unwrap();
            assert_eq!((made.status, made.proposal.is_some()), (status, status == Status::Proposed), "{key} by {by}");
        }
    }
}
