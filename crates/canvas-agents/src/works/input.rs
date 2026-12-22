//! What the Keeper gives the factory page: everything about one group, whole.
//! The page (`canvas_model::works::FactoryPage`) is made from it: cut to its
//! limits, with the totals, goals, requests and what needs the person.

use canvas_model::todos::Todo;
use canvas_model::works::{
    Ask, ControlView, Finding, Fresh, HandledView, HealthView, LoopView, NeedView, PageSource, ResourceView, RoundView, RunState, RunView, StageView, StandingView, TileSpec, Unconnected, WaitView, WrongView,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageInput {
    /// `works::key` of the canvas and group.
    pub key: String,
    pub group: String,
    pub name: String,
    pub folder: String,
    pub source: PageSource,
    pub round_label: String,
    pub state: RunState,
    pub summary: String,
    pub fresh: Fresh,
    pub rounds: Vec<RoundView>,
    pub asks: Vec<Ask>,
    /// Questions about tickets, which their source keeps (the service adds
    /// them; one that is in `asks` too, by its key, is not shown twice).
    pub source_asks: Vec<NeedView>,
    pub wrong: Vec<WrongView>,
    /// What could not be read, a sentence each (`FactoryPage::gaps`).
    pub gaps: Vec<String>,
    pub handled: Vec<HandledView>,
    /// The weekly check: ids of `handled`.
    pub check: Vec<String>,
    pub stages: Vec<StageView>,
    pub runs: Vec<RunView>,
    pub failed: Vec<RunView>,
    /// How many runs are finished (`FactoryPage::finished_total`).
    pub finished_total: u32,
    pub waits: Vec<WaitView>,
    pub loops: Vec<LoopView>,
    pub controls: Vec<ControlView>,
    pub health: HealthView,
    pub findings: Vec<Finding>,
    pub unconnected: Option<Unconnected>,
    pub live_until_ms: u64,
    pub emergency: bool,
    pub standing: Vec<StandingView>,
    pub resources: Vec<ResourceView>,
    pub goals_limit: u32,
    /// Files with the rules.
    pub rules: Vec<String>,
    pub tiles: Vec<TileSpec>,
    /// Tiles on the calm view (ids).
    pub pinned: Vec<String>,
    /// The todo book could not be read: `todos` says nothing.
    pub todos_unknown: bool,
    /// The group's todos.
    pub todos: Vec<Todo>,
    /// Waiting messages.
    pub messages: Vec<NeedView>,
}
