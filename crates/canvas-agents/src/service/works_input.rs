//! Between the page and the factories: what the page is made of
//! ([`page_inputs`]) and what a window does on it ([`action`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use canvas_host::server::Client;
use canvas_model::todos::TodoBook;
use canvas_model::works::{LinkView, Msg, Op};

use super::{Shared, sources, works, works_page};
use crate::protocol::ServiceMsg;
use crate::works::host::{View, allowed};
use crate::works::input::{Around, Offer, PageInput, offer, rounds, there, watch_link};
use crate::works::{person, watch};

/// The connected factories: group → key. (None while the list is not read.)
pub(super) fn connected(shared: &Shared) -> BTreeMap<String, String> {
    works::factories(shared).list.iter().map(|view| (view.reg.group.clone(), view.reg.key.clone())).collect()
}

/// The pages of the connected factories of `canvas`, and why nobody can say
/// which they are (empty: they are all there). `book`: `None`, it cannot be read.
pub(super) fn page_inputs(shared: &Shared, canvas: &str, book: Option<&TodoBook>, now: u64) -> (Vec<PageInput>, String) {
    let home = &shared.instance.home;
    let factories = works::factories(shared);
    let here: Vec<_> = factories.list.iter().filter(|view| view.reg.canvas == canvas).collect();
    if here.is_empty() {
        return (Vec::new(), factories.unread.clone());
    }
    let watch = watch_link(watch::last(home), now);
    (here.into_iter().map(|view| input(home, view, book, &watch, now)).collect(), factories.unread.clone())
}

fn input(home: &Path, view: &View, book: Option<&TodoBook>, watch: &LinkView, now: u64) -> PageInput {
    let folder = Path::new(&view.reg.folder);
    let offer = view.to_approve.as_ref().map(|_| offer(folder)).unwrap_or_default();
    let spec = view.facts.as_ref().map(|facts| &facts.file).or(view.file.as_deref());
    let mut input = PageInput::of_factory(view, &Around { book, person: &person::read(home, &view.reg.key), offer: &offer, there: &there(folder, spec), watch, handled_since_ms: None, now });
    input.chat = crate::works::chat::view(home, view);
    match crate::works::feedback::read(home, &view.reg.key) {
        Ok(threads) => input.feedback = threads,
        Err(why) => input.gaps.push(format!("Feedback is unavailable: {why}")),
    }
    input
}

/// One factory of any canvas, open or not, with what was handled since the
/// brief before this one (`None`: it is not connected, or its last look failed).
pub(super) fn for_brief(shared: &Shared, key: &str, book: &TodoBook, now: u64) -> Option<PageInput> {
    let home = &shared.instance.home;
    let factories = works::factories(shared);
    let view = factories.list.iter().find(|view| view.reg.key == key && view.facts.is_some() && view.unread.is_empty() && view.asks.is_ok())?;
    let person = person::read(home, key).ok()?;
    let watch = watch_link(watch::last(home), now);
    Some(PageInput::of_factory(view, &Around { book: Some(book), person: &Ok(person), offer: &Offer::default(), there: &BTreeMap::new(), watch: &watch, handled_since_ms: Some(now.saturating_sub(canvas_model::works::keeper::DAY)), now }))
}

/// What a group without a factory keeps too: its questions and its rounds.
/// `unread`: why nobody can say that it has none.
pub(super) fn without_factory(shared: &Shared, input: &mut PageInput, unread: &str) {
    if !unread.is_empty() {
        // Perhaps it is connected: then there is nothing to connect.
        (input.unconnected, input.needs_unknown) = (None, true);
        input.gaps.push(format!("Nobody can say whether this group has a factory: {}.", unread.trim_end_matches('.')));
    }
    let home = &shared.instance.home;
    asked(input, person::asks(home, &input.key));
    match person::read(home, &input.key) {
        Ok(person) => input.rounds = rounds(&person),
        Err(why) => input.gaps.push(format!("The rounds cannot be read: {why}")),
    }
}

/// Questions that cannot be read are not "no questions".
fn asked(input: &mut PageInput, asks: Result<Vec<canvas_model::works::Ask>, String>) {
    match asks {
        Ok(asks) => input.asks = asks,
        Err(why) => {
            input.needs_unknown = true;
            input.gaps.push(format!("The questions cannot be read: {why}"));
        }
    }
}

/// Where an operation of the page goes.
#[derive(Debug, PartialEq)]
enum Way {
    /// A source keeps the question.
    Source { factory: String, need: String, rev: u64, choice: u8 },
    /// The thread of the factories does it.
    Factory(Op),
    Refused(String),
}

fn way(op: Op) -> Way {
    match op {
        Op::Answer { need, note, .. } if need.starts_with(SOURCE) && !note.trim().is_empty() => Way::Refused("This question takes no note. Nothing was changed.".into()),
        Op::Answer { factory, need, rev, choice, .. } if need.starts_with(SOURCE) => Way::Source { factory, need, rev, choice },
        // The page names a loop with its factory; the file does not.
        Op::Loop { factory, id, act } => Way::Factory(Op::Loop { id: of_file(&factory, id), factory, act }),
        Op::LoopFeedback { factory, id, text } => Way::Factory(Op::LoopFeedback { id: of_file(&factory, id), factory, text }),
        op => Way::Factory(op),
    }
}

/// How the id of a source's question begins.
const SOURCE: &str = "source:";

/// The id of a loop in the file of `factory`. Another one stays as it is,
/// and is refused as unknown.
fn of_file(factory: &str, id: String) -> String {
    let own = id.strip_prefix("factory:").and_then(|rest| rest.strip_prefix(factory)).and_then(|rest| rest.strip_prefix('/')).map(str::to_owned);
    own.unwrap_or(id)
}

/// A window's operation on a factory (`{"action": "works", "request": …,
/// "op": …}`; false: `value` is none). Only windows' messages come here, never
/// a file of the bus inbox: this is the person's word. That window gets one
/// answer.
pub(super) fn action(shared: &Shared, client: &Arc<Client>, value: &serde_json::Value) -> bool {
    if value["action"].as_str() != Some("works") {
        return false;
    }
    let request = value["request"].as_str().unwrap_or_default().to_owned();
    let result = match serde_json::from_value::<Op>(value["op"].clone()).map(way) {
        Ok(Way::Factory(op)) => {
            // It answers, and wakes the page, when it is done.
            let looking_at = value["lead_context"].as_str().unwrap_or_default().chars().take(4096).collect();
            works::person_op(shared, client, request, op, looking_at);
            return true;
        }
        Ok(Way::Source { factory, need, rev, choice }) => {
            let op = Op::Answer { factory: factory.clone(), need: need.clone(), rev, choice, note: String::new() };
            let who = super::who::of(shared, client);
            works::log_action(shared, &format!("sources: an answer to {need} through {}", who.words()));
            let routing = works_page::routing_of(shared, client.id);
            if let Err(why) = allowed(&op, &who.sender().0) {
                Err(why)
            } else if routing.groups.iter().any(|g| canvas_model::works::key(&routing.canvas, &g.id) == factory) {
                sources::answer_on_page(shared, &routing.canvas, &need, rev, choice, &who.sender().1)
            } else {
                Err("That factory is on another canvas than this window. Nothing was changed.".to_owned())
            }
        }
        Ok(Way::Refused(why)) => Err(why),
        Err(e) => Err(format!("The service does not understand this ({e}): restart it after an update of Atelier. Nothing was changed.")),
    };
    let (ok, message) = result.map_or_else(|why| (false, why), |text| (true, text));
    client.send(ServiceMsg::Works { json: serde_json::to_string(&Msg::Answer { request, ok, message }).unwrap_or_default() });
    works_page::wake(shared);
    true
}

#[cfg(test)]
mod tests {
    use canvas_model::works::LoopAct;

    use super::*;

    #[test]
    fn questions_that_cannot_be_read_are_not_none() {
        let mut input = PageInput::default();
        asked(&mut input, Ok(Vec::new()));
        assert!(!input.needs_unknown && input.gaps.is_empty());
        asked(&mut input, Err("it is damaged".into()));
        assert!(input.needs_unknown && input.gaps.len() == 1);
        let page = works_page::project(&input, 1_000);
        assert!(page.needs_unknown && !canvas_model::works::calm::calm(&page, 1_000).headline.contains("Nothing needs you"));
    }

    #[test]
    fn an_answer_of_a_source_goes_to_the_source_and_a_loop_has_the_id_of_its_file() {
        let answer = |need: &str, note: &str| way(Op::Answer { factory: "k".into(), need: need.into(), rev: 3, choice: 1, note: note.into() });
        assert_eq!(answer("source:s1:7", ""), Way::Source { factory: "k".into(), need: "source:s1:7".into(), rev: 3, choice: 1 });
        assert!(matches!(answer("source:s1:7", "But why?"), Way::Refused(_)));
        assert!(matches!(answer("a1", "But why?"), Way::Factory(Op::Answer { .. })));
        let of = |id: &str| match way(Op::Loop { factory: "k".into(), id: id.into(), act: LoopAct::Run }) {
            Way::Factory(Op::Loop { id, .. }) => id,
            other => panic!("{other:?}"),
        };
        assert_eq!((of("factory:k/ideas"), of("factory:other/ideas"), of("ideas")), ("ideas".into(), "factory:other/ideas".into(), "ideas".into()));
    }
}
