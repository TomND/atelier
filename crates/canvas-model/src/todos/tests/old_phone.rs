//! A phone from before goals, requests and sources keeps working: these are
//! the types it was built with (commit c90c165 of `todos.rs`, only what it
//! reads). A word that they do not know would cost it the whole snapshot, so
//! they never change here.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::*;
use crate::works::ask::NewAsk;
use crate::works::sources::SourceSummary;

macro_rules! old_words {
    ($($name:ident { $($word:ident),* })*) => { $(
        #[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { #[default] $($word),* }
    )* };
}

mod old {
    use super::*;

    old_words! {
        OldStatus { Backlog, Proposed, Todo, InProgress, InReview, Done, Canceled }
        OldResolution { Done, WontDo, Duplicate, Declined, Obsolete }
        OldType { Feature, Bug, Improvement, Optimization, Chore, Docs, Research }
        OldPriority { None, Urgent, High, Medium, Low }
        OldRelKind { Related, BlockedBy, DiscoveredFrom, DuplicateOf }
        OldLinkKind { Url, Session, Pr, Note, Report, File }
        OldActorKind { Human, Agent, Bot }
        OldLogKind { History, Note }
        OldAddPolicy { Direct, Proposed }
    }

    macro_rules! old_data {
        ($($name:ident { $($field:ident: $kind:ty),* })*) => { $(
            #[derive(Deserialize, Clone, Debug, Default, PartialEq)]
            #[serde(default)]
            pub struct $name { $(pub $field: $kind),* }
        )* };
    }

    old_data! {
        OldActor { kind: OldActorKind, session: Option<String>, name: Option<String> }
        OldClaim { by: OldActor, ms: u64 }
        OldLink { kind: OldLinkKind, target: String, title: String }
        OldRelation { kind: OldRelKind, id: String }
        OldCheck { text: String, done: bool }
        OldLog { ms: u64, by: OldActor, kind: OldLogKind, text: String }
        OldProposal { why: String, ms: u64 }
        OldPolicy { agent_adds: OldAddPolicy, agents_may_close: bool, start_on_vm: bool }
        OldBoard { id: String, name: String, prefix: String, parent: Option<String>, x: i32, y: i32, w: i32, h: i32, color: u8, wip: Option<u32>, statuses: BTreeMap<String, String>, canvas_groups: Vec<String>, notes: Option<String>, policy: OldPolicy, created_by: OldActor, created_ms: u64 }
        OldTodo { id: String, title: String, r#type: OldType, status: OldStatus, resolution: Option<OldResolution>, priority: OldPriority, blocked: Option<String>, blocker: bool, board: String, parent: Option<String>, rank: String, body: String, note: Option<String>, labels: Vec<String>, checklist: Vec<OldCheck>, relations: Vec<OldRelation>, links: Vec<OldLink>, log: Vec<OldLog>, proposal: Option<OldProposal>, created_by: OldActor, claimed_by: Option<OldClaim>, created_ms: u64, updated_ms: u64, done_ms: Option<u64>, rev: u64 }
        OldSettings { mirror: Option<String> }
        OldBook { version: u32, rev: u64, boards: Vec<OldBoard>, todos: Vec<OldTodo>, seq: BTreeMap<String, u32>, settings: OldSettings }
        OldSnapshot { todos: Option<OldBook> }
    }
}

fn reads<T: DeserializeOwned>(value: impl serde::Serialize) {
    let text = serde_json::to_string(&value).unwrap();
    assert!(serde_json::from_str::<T>(&text).is_ok(), "an older phone cannot read {text}");
}

#[test]
fn an_older_phone_opens_a_book_with_every_new_field() {
    let mut book = demo_book();
    for (i, todo) in book.todos.iter_mut().enumerate() {
        let new = everything();
        *todo = Todo { id: todo.id.clone(), title: todo.title.clone(), kind: todo.kind, status: todo.status, resolution: todo.resolution, priority: todo.priority, blocked: todo.blocked.clone(), blocker: todo.blocker, board: todo.board.clone(), parent: todo.parent.clone(), rank: todo.rank.clone(), body: todo.body.clone(), note: todo.note.clone(), labels: todo.labels.clone(), checklist: todo.checklist.clone(), relations: todo.relations.clone(), links: todo.links.clone(), log: todo.log.clone(), proposal: todo.proposal.clone(), created_by: todo.created_by.clone(), claimed_by: todo.claimed_by.clone(), created_ms: todo.created_ms, updated_ms: todo.updated_ms, done_ms: todo.done_ms, rev: todo.rev, level: [Level::Goal, Level::Request, Level::Step][i % 3], ..new };
    }
    book.migration = Some(Migration { ms: NOW, labels: vec!["owner".into()], candidates: vec!["DEC-001".into()], decided: false });
    book.applied = vec!["k1".into()];
    let source = SourceSummary { id: "s1".into(), asks: vec![NewAsk { key: "source:same:s1:x".into(), title: "?".into(), choices: vec!["Yes".into()], ..Default::default() }], ..Default::default() };
    let snapshot = crate::bus::Snapshot { todos: Some(book.clone()), sources: Some(vec![source]), ..Default::default() };
    let seen: old::OldSnapshot = serde_json::from_str(&serde_json::to_string(&snapshot).unwrap()).expect("the older phone keeps its boards");
    let seen = seen.todos.unwrap();
    assert_eq!((seen.version, seen.boards.len(), seen.todos.len(), seen.seq.len()), (VERSION, book.boards.len(), book.todos.len(), book.seq.len()));
    for (old, new) in seen.todos.iter().zip(&book.todos) {
        assert_eq!((&old.id, &old.title, &old.body, &old.board, &old.parent), (&new.id, &new.title, &new.body, &new.board, &new.parent));
        assert_eq!((old.links.len(), old.relations.len(), old.log.len(), old.checklist.len(), old.done_ms, old.resolution.is_some()), (new.links.len(), new.relations.len(), new.log.len(), new.checklist.len(), new.done_ms, new.resolution.is_some()));
    }
}

#[test]
fn an_older_phone_knows_every_word_of_its_fields() {
    Status::ALL.into_iter().for_each(reads::<old::OldStatus>);
    TodoType::ALL.into_iter().for_each(reads::<old::OldType>);
    Priority::ALL.into_iter().for_each(reads::<old::OldPriority>);
    [Resolution::Done, Resolution::WontDo, Resolution::Duplicate, Resolution::Declined, Resolution::Obsolete].into_iter().for_each(reads::<old::OldResolution>);
    [RelKind::BlockedBy, RelKind::Related, RelKind::DiscoveredFrom, RelKind::DuplicateOf].into_iter().for_each(reads::<old::OldRelKind>);
    [LinkKind::Session, LinkKind::Pr, LinkKind::Note, LinkKind::Report, LinkKind::File, LinkKind::Url].into_iter().for_each(reads::<old::OldLinkKind>);
    [ActorKind::Human, ActorKind::Agent, ActorKind::Bot].into_iter().for_each(reads::<old::OldActorKind>);
    [LogKind::Note, LogKind::History].into_iter().for_each(reads::<old::OldLogKind>);
    [AddPolicy::Direct, AddPolicy::Proposed].into_iter().for_each(reads::<old::OldAddPolicy>);
}
