//! The Factory space (`Ctrl+4`): each factory of the canvas on one calm page,
//! where a person answers, judges and steers it
//! (docs/superpowers/specs/2026-12-21-factory-design.md, §10).
//!
//! - [`State`] is `App::works` (this window's page).
//! - The page itself is the service's (`ServiceMsg::Works`, [`data`]): it is
//!   drawn as it came, with its age, and never as current when it is not.
//! - Looking starts and changes nothing: clicks on lines, arrows, Tab and
//!   links only view. Only a named button, its key, or Enter in an input acts.
//! - Every state has a mark and a word; a colour is never the only sign.
//!
//! The spaces foundation calls the entry points below, as for `tasks/`; the
//! page has no panel on the right.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use canvas_model::todos::{Seen, TodoOp, VerdictKind};
use canvas_model::works::{ControlAct, FactoryPage, LoopAct, NoteState, Op, PageSource, PageTarget, QueueAct, RunState, StandingAct, TellKind, WorksPage, calm};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::{App, Focus};
use crate::dialogs::Modal;
use crate::input::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use crate::modals::Outcome;
use crate::paint::{ACCENT, ATTENTION, GRAY, TEXT, bold, fg};
use crate::reports::ReportAction;
use crate::spaces::{GoItem, NavTarget, Space};
use crate::ui_modals::Ctx;

pub mod data;
pub mod demo;
mod examples;
pub(crate) mod feedback;
mod finished;
mod forms;
mod goals;
pub(crate) use goals::state as goal_state;
mod health;
pub(crate) use health::sentence as health_sentence;
pub(crate) use overview::state_line as factory_state;
pub(crate) mod lead;
mod loops;
mod mentions;
mod needs;
mod outbox;
mod overview;
mod pages;
mod queue;
#[cfg(test)]
mod review;
mod round;
mod rows;
mod rules;
mod send;
mod side;
pub(crate) mod split;
mod tell;
mod threads;
mod tiles;
#[cfg(test)]
pub(crate) mod tests;

pub use forms::{drop_picture, wants_picture};
pub(crate) use forms::{start_upload, finish_upload};
pub use queue::Bulk;
pub use rows::dashboard::{dashboard_link, dashboard_pane, preview_html};
pub(crate) use send::todo_refused;

/// The screens of a factory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Screen {
    #[default]
    Overview,
    Round,
    Needs,
    Goals,
    Queue,
    Loops,
    Rules,
    Outbox,
    Health,
    Feedback,
}

impl Screen {
    /// In the sidebar's order.
    pub const ALL: [Screen; 10] = [Screen::Overview, Screen::Round, Screen::Needs, Screen::Goals, Screen::Queue, Screen::Loops, Screen::Rules, Screen::Outbox, Screen::Health, Screen::Feedback];

    /// Its name in the sidebar (a factory has its own word for a round).
    pub fn name(self, page: &FactoryPage) -> String {
        match self {
            Screen::Overview => "Overview".into(),
            Screen::Round => calm::round_label(page),
            Screen::Needs => "Needs you".into(),
            Screen::Goals => "Goals".into(),
            Screen::Queue => "Queue".into(),
            Screen::Loops => "Loops".into(),
            Screen::Rules => "Rules & skills".into(),
            Screen::Outbox => "Outbox".into(),
            Screen::Health => "Health".into(),
            Screen::Feedback => "Feedback".into(),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Screen::Overview => "overview",
            Screen::Round => "round",
            Screen::Needs => "needs",
            Screen::Goals => "goals",
            Screen::Queue => "queue",
            Screen::Loops => "loops",
            Screen::Rules => "rules",
            Screen::Outbox => "outbox",
            Screen::Health => "health",
            Screen::Feedback => "feedback",
        }
    }

    pub fn parse(key: &str) -> Option<Screen> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }
}

/// This window's Factory space (`App::works`).
#[derive(Clone, Debug, Default)]
pub struct State {
    /// The last page (`None`: none yet, or a service without factories).
    pub page: Option<WorksPage>,
    /// When it arrived.
    pub arrived: Option<Instant>,
    /// The factory shown (its key; empty or gone: the first).
    pub factory: String,
    pub screen: Screen,
    feedback_filter: String,
    loop_result: Option<(String, u64)>,
    feedback_search: String,
    feedback_full: Option<(String, canvas_model::works::feedback::Thread)>,
    /// What the queue shows.
    pub(crate) queue: queue::Filter,
    work_source: String,
    expanded_need: Option<(String, u64)>,
    /// Which finished work shows.
    pub(crate) finished: queue::Filter,
    /// The group of what no user sees is open.
    pub(crate) quiet_open: bool,
    /// The working view instead of the calm one (this window's, off when it opens).
    pub working: bool,
    pub split: bool,
    pub(crate) split_group: String,
    split_terminal: bool,
    custom_view: String,
    chat_open: bool,
    thread: HashMap<String, String>,
    delivery: HashMap<String, lead::Delivery>,
    receipts: HashMap<String, lead::Receipt>,
    no_context: std::collections::HashSet<String>,
    pinned_context: HashMap<String, String>,
    history: HashMap<String, Vec<String>>,
    chat_side: bool,
    chat_search: String,
    uploads: HashMap<String, usize>,
    /// The selected line of each screen (its id).
    pub selected: HashMap<Screen, String>,
    pub scroll: HashMap<Screen, usize>,
    /// The highlighted row of the sidebar, among its selectable rows.
    pub(crate) side_sel: usize,
    pub(crate) side_scroll: usize,
    pub(crate) link: data::Link,
    /// "Tell the factory", and what was typed for the factories not shown.
    pub tell: tell::Tell,
    drafts: HashMap<(String, &'static str), crate::dialogs::TextInput>,
    /// Requests on their way (their ids).
    pub(crate) pending: BTreeMap<String, send::Pending>,
    /// Operations without an answer yet: request → the operation. They stay
    /// after the wait, so that the same one goes out with the same id.
    pub(crate) unanswered: BTreeMap<String, String>,
    /// Answers that need more room than a notice, until nothing else is open.
    pub(crate) said: Vec<(bool, String)>,
    /// The page changed places under the person's hand, then.
    pub(crate) moved: Option<Instant>,
    /// Notes that go with the answers to asks (by [`forms::of`]).
    pub(crate) notes: forms::Texts,
    /// What a person opened last on a screen (its id): when it is not there,
    /// the page says so, and no other line stands in for it.
    pub(crate) target: Option<(Screen, String)>,
    /// Refused words that wait until no other dialog is open.
    pub(crate) kept: Vec<forms::Form>,
    /// All of the question on screen was seen.
    pub(crate) confirm_seen: bool,
    /// The build of the last note of each round (by [`forms::of`]).
    pub(crate) builds: forms::Texts,
    /// The approval on screen: its fingerprint, whether its end was seen,
    /// and the last first line.
    pub(crate) connect_seen: Option<(String, bool, usize)>,
    /// The next drawing brings the selected line into view.
    pub(crate) reveal: bool,
    /// The button that Tab reached, of [`rows::Drawn::buttons`].
    pub(crate) button: Option<usize>,
    /// What the detail of a screen shows, while the selected line is one of
    /// the detail itself.
    pub(crate) chosen: HashMap<Screen, String>,
    /// Where the selected line of each screen was.
    pub(crate) sel_at: HashMap<Screen, usize>,
    pub(crate) drawn: rows::Drawn,
    dashboard: Option<rows::dashboard::Dashboard>,
    pub(crate) reading: String,
    reading_report: Option<Result<std::sync::Arc<crate::reports_model::Content>, String>>,
    visits: HashMap<String, u64>,
    previous_visit: Option<u64>,
    /// Keyboard navigation uses the native grid and its exact scroll positions.
    native: bool,
    /// The pages of tiles, by factory and tile.
    pub(crate) documents: HashMap<String, pages::Document>,
    /// The service's clock, held still (demo mode, tests).
    pub(crate) frozen: Option<u64>,
}

impl State {
    /// A window's state: the three invented factories in demo mode.
    pub fn new(demo: bool) -> State {
        let mut state = State::default();
        if demo {
            let page = demo::page();
            state.frozen = Some(page.sent_ms);
            state.arrived = Some(Instant::now());
            state.page = Some(page);
        }
        state
    }

    /// The service's clock now (Unix ms), as far as this window can tell:
    /// ages on the page are counted from it, never from the client's clock.
    /// 0 without a page.
    pub fn service_now(&self) -> u64 {
        self.frozen.unwrap_or_else(|| self.service_at(Instant::now()))
    }

    pub(crate) fn service_at(&self, now: Instant) -> u64 {
        match (&self.page, self.arrived) {
            (Some(page), Some(arrived)) => page.sent_ms.saturating_add(now.saturating_duration_since(arrived).as_millis() as u64),
            (Some(page), None) => page.sent_ms,
            _ => 0,
        }
    }

    /// Holds the service's clock still at `now_ms` (tests, screenshots).
    pub fn freeze(&mut self, now_ms: u64) {
        self.frozen = Some(now_ms);
    }

    /// A factory by its key.
    pub fn factory(&self, key: &str) -> Option<&FactoryPage> {
        self.page.as_ref()?.factories.iter().find(|f| f.id == key)
    }
}

/// The page's commands (`dialogs::Action::Works`).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Reading(String),
    Discuss { context: String, new: bool },
    /// Views a screen of a factory (empty: the one shown), at a line. A jump
    /// (back returns).
    Show { factory: String, screen: Screen, item: String },
    Stage(usize),
    CustomView(String),
    Chat(bool),
    LeadPanel(bool),
    LeadStart,
    AskLead,
    Split(String),
    LocateRun(String, String),
    LeadStop,
    LeadFind,
    LeadContext,
    LeadPreview,
    LeadCopy,
    LeadReference,
    Threads,
    ThreadActivity,
    Thread(String),
    NewThread(bool),
    LeadInput(String),
    PointAt(String),
    /// Views a place that a line leads to.
    Link(PageTarget),
    /// The box of a run on the canvas, else what is known of it.
    ViewRun(String),
    ViewNode(String),
    GoTasks(String),
    /// A file in the notebook.
    OpenNote(String),
    /// A file or an address that shows a result: opened, never executed.
    OpenProof(String),
    OpenReport(String),
    OpenPassage { id: String, passage: canvas_model::works::feedback::Passage, width: u16 },
    MarkRead(Vec<String>),
    /// What is known of a note of a round.
    NoteFacts(String),
    /// What an approval would change.
    Difference(String),
    /// A notice (why something cannot be pressed now).
    Say(String),
    /// How to make a factory.
    Add,
    /// The list of what a group's file may run, to approve it.
    Connect(String),
    /// The calm or the working view.
    View { working: bool },
    /// The next thing that needs the person, over all factories.
    NextNeed,
    WorkSource(String),
    NeedMore(String, u64),
    /// The keyboard to "tell the factory" (`None`: the kind as it is).
    TellStart(Option<TellKind>),
    /// Another kind (`None`: the next one).
    TellKind(Option<TellKind>),
    TellSend,
    /// Answers an ask as it was at `rev`; `sure`: after the question that
    /// comes before an answer that cannot be undone.
    Answer { need: String, rev: u64, choice: u8, sure: bool },
    /// Answers these lines of a list: (id, revision), as they stood on the
    /// screen when the button was drawn.
    AnswerLines { list: String, lines: Vec<(String, u64)>, choice: u8, sure: bool },
    AskBack(String),
    NeedNote(String),
    Reopen(String),
    /// Accepts or declines an idea (a todo).
    Propose { todo: String, accept: bool },
    /// Verdicts on finished work (a todo).
    Good(String),
    NotRight(String),
    /// The question before one *Good* for all finished work that shows: the
    /// ones of one group.
    GoodAsk(finished::Group),
    /// Opens or closes the group of what no user sees, says the worker.
    QuietOpen,
    /// *Good* for these todos of a factory, as they were at that question.
    GoodMany { factory: String, todos: Vec<Seen> },
    /// Which finished work shows: the form, or all again.
    FinishedFilter { clear: bool },
    StartRound,
    AddNote(String),
    EndRound(String),
    Undo(String),
    Loop { id: String, act: LoopAct },
    LoopFeedback(String),
    LoopResult { id: String, at_ms: u64 },
    Feedback(Box<canvas_model::works::feedback::Submission>),
    FeedbackFilter(String),
    FeedbackSearch,
    FeedbackSelect(String),
    FeedbackRead(String),
    AskItem(Box<canvas_model::works::feedback::Item>),
    ReaderFeedback { factory: String, item: Box<canvas_model::works::feedback::Item>, passage: Option<canvas_model::works::feedback::Passage>, ask: bool },
    NewGoal,
    PinTile { tile: String, on: bool },
    Control(ControlAct),
    StopNow(bool),
    /// An operation that a dialog confirmed.
    Send(Op),
    /// Lets the factory do something without asking, or changes such an
    /// approval: a dialog says all of it first, with how long and how often.
    Grant { need: String, rev: u64 },
    /// Asks for the handover file of another engine.
    TakeOver,
    /// Ends a standing approval, or declines one (its id).
    EndStanding(String),
    /// The question before many todos of the queue change: those that show,
    /// or those on hold for one reason.
    QueueAsk { bulk: queue::Bulk, group: Option<String> },
    /// One act for these todos.
    QueueMany { ids: Vec<String>, act: QueueAct },
    /// What the queue shows: the form, or all again.
    QueueFilter { clear: bool },
    /// Another mode for the budget of an agent program.
    BudgetAsk(String),
    /// A resource for the person, for a time.
    ClaimAsk(String),
    /// Asks before it takes the factory off; first a stop when agents work.
    DisconnectAsk,
    /// What an agent said to a question.
    ReadAnswer(String),
    /// Copies an example factory into the folder of a group, after a question.
    Example { group: String, id: String },
}

impl Action {
    /// Whether it changes something at the service (or opens the dialog that
    /// does): such a button is off while the page is not of now.
    pub fn acts(&self) -> bool {
        use Action::*;
        matches!(
            self,
            Feedback(_) |
            Answer { .. } | AnswerLines { .. } | AskBack(_) | NeedNote(_) | Reopen(_) | Propose { .. } | Good(_) | NotRight(_) | GoodAsk(_) | GoodMany { .. } | EndRound(_) | Undo(_) | Loop { .. } | LoopFeedback(_) | PinTile { .. } | Control(_) | StopNow(_) | Send(_) | Grant { .. } | TakeOver | EndStanding(_) | QueueAsk { .. } | QueueMany { .. } | BudgetAsk(_) | ClaimAsk(_) | DisconnectAsk
        )
    }
}

/// On the page of a window that the service does not know.
const LOOK_ONLY: &str = "◌ You cannot approve, answer or release here. Do it on the computer where Atelier runs, or pair this device: `atelier remote pair` there.";
/// A press on such a button.
const NOT_HERE: &str = "Not in this window: use the computer where Atelier runs, or pair this device there (atelier remote pair).";

/// This window cannot decide (`WorksPage::look_only`).
fn looks_only(app: &App) -> bool {
    app.works.page.as_ref().is_some_and(|page| page.look_only)
}

/// The service would refuse this from this window.
fn refused(app: &App, action: &Action) -> bool {
    if !looks_only(app) {
        return false;
    }
    match action {
        Action::Feedback(_) | Action::AskItem(_) => true,
        Action::Answer { .. } | Action::AnswerLines { .. } | Action::GoodAsk(_) | Action::GoodMany { .. } | Action::Grant { .. } | Action::TakeOver | Action::Connect(_) | Action::Example { .. } | Action::Loop { act: LoopAct::Up, .. } | Action::Control(ControlAct::EndEmergency) => true,
        // A pause can end from here, a stop cannot.
        Action::Control(ControlAct::Resume) => data::current(app).is_some_and(|page| page.emergency || page.state == RunState::Stopped),
        Action::Send(op) => op.decides(),
        // On the boards of a factory such a window may only propose.
        Action::Good(_) | Action::NotRight(_) | Action::Propose { .. } => data::current(app).is_some_and(|page| page.source != PageSource::Group),
        // Holding work is allowed from here, starting it sooner is not.
        Action::QueueAsk { bulk, .. } => *bulk != queue::Bulk::Hold,
        Action::QueueMany { act, .. } => Op::QueueMany { factory: String::new(), todos: Vec::new(), act: act.clone() }.decides(),
        _ => false,
    }
}

/// Click targets the module registers (`dialogs::Hit::Works`).
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    /// A button, link or row that runs a command (left button).
    Do(Action),
}

/// The module's dialogs (`Modal::Works`).
#[derive(Clone, Debug)]
pub enum Dialog {
    /// A message with an OK button (`top`: the first line shown).
    Info { title: String, lines: Vec<String>, top: usize },
    Confirm(forms::Confirm),
    Form(forms::Form),
    Connect(forms::Connect),
}

fn info(app: &mut App, title: &str, lines: Vec<String>) {
    app.modals.push(Modal::Works(Box::new(Dialog::Info { title: title.into(), lines, top: 0 })));
}

impl Dialog {
    /// The factory that it is for.
    pub(crate) fn factory(&self) -> Option<&str> {
        match self {
            Dialog::Confirm(c) => Some(&c.factory),
            Dialog::Form(f) => Some(&f.factory),
            Dialog::Info { .. } | Dialog::Connect(_) => None,
        }
        .filter(|f| !f.is_empty())
        .map(String::as_str)
    }
}

/// Asks before something that cannot be taken back, for the factory shown.
fn confirm(app: &mut App, mut confirm: forms::Confirm) {
    confirm.factory = data::current(app).map(|f| f.id.clone()).unwrap_or_default();
    app.works.confirm_seen = false;
    app.modals.push(Modal::Works(Box::new(Dialog::Confirm(confirm))));
}

/// Opens a form for the factory shown (a refused one keeps its own).
fn form(app: &mut App, mut form: forms::Form) {
    if form.factory.is_empty() {
        form.factory = data::current(app).map(|f| f.id.clone()).unwrap_or_default();
    }
    app.modals.push(Modal::Works(Box::new(Dialog::Form(form))));
}

/// Runs a command.
pub fn run(app: &mut App, action: Action) {
    app.needs_draw = true;
    if refused(app, &action) {
        return app.notify(NOT_HERE, true);
    }
    let factory = data::current(app).map(|f| f.id.clone()).unwrap_or_default();
    match action {
        Action::Reading(item) => {
            app.works.tell.active = false;
            if app.works.tell.input.text.is_empty() { app.works.pinned_context.remove(&tell::topic(app)); }
            if let Some(id) = item.strip_prefix("report:") {
                rows::dashboard::load_reading_report(app, id);
            }
            if item == "activity" && app.works.reading != item {
                let now = data::now(app);
                app.works.previous_visit = app.works.visits.insert(factory, now);
            }
            app.works.reading = item;
        }
        Action::Discuss { context, new } => {
            if lead::id(app).is_none() {
                run(app,Action::LeadPanel(true));
                return run(app,Action::LeadInput(context));
            }
            if new {
                if let Some(why) = data::current(app).and_then(|page|data::off(app,page)) { return app.notify(why,true); }
                return threads::new_with_context(app,false,context);
            }
            run(app,Action::AskLead);
            let key = tell::topic(app);
            if app.works.delivery.contains_key(&key) || !app.works.tell.input.text.is_empty() {
                return app.notify("Finish this draft or open a new thread. Its context is unchanged.",false);
            }
            app.works.no_context.remove(&key);
            app.works.pinned_context.insert(key,context);
        }
        Action::Split(id) => split::toggle(app, id),
        Action::LocateRun(factory, id) => {
            split::locate(app, factory, id.clone());
            if data::current(app).is_some_and(|p| p.runs.iter().any(|r| r.id == id && (!r.transcript.is_empty() || app.doc.node(&r.node).is_some()))) {
                run(app, Action::ViewRun(id));
            }
        }
        Action::Show { factory: other, screen, item } => {
            if screen == Screen::Loops { app.works.loop_result = None; }
            if screen == Screen::Feedback {
                app.works.feedback_filter = if item.is_empty() { String::new() } else { "all".into() };
                app.works.feedback_search.clear();
            }
            let factory = if other.is_empty() { factory } else { other };
            app.navigate(Space::Works, NavTarget::Works { factory, screen, item });
        }
        Action::Link(target) => open_target(app, &factory, &target),
        Action::Stage(index) => {
            let Some(page) = data::current(app) else { return };
            let Some(stage) = page.stages.get(index) else { return };
            let name = rows::clean(&stage.name);
            let (run, rest) = overview::stage_counts(stage);
            let mut lines = vec![run, rest];
            let here = |s: &str| !s.is_empty() && (s == stage.id || s == stage.name);
            for r in page.runs.iter().filter(|r| here(&r.stage)) {
                lines.push(format!("{} {} · {}", r.live_state().glyph(), rows::clean(&r.title), rows::clean(&r.agent)));
            }
            for r in page.requests.iter().filter(|r| here(&r.stage)) {
                lines.push(format!("{} {}", r.state.glyph(), rows::clean(&r.title)));
            }
            info(app, &name, lines);
        }
        Action::ViewRun(id) => {
            if app.works.split && app.space == Space::Works { split::locate(app, factory, id.clone()); }
            let Some(page) = data::current(app) else { return };
            let live = page.runs.iter().find(|r| r.id == id);
            let run = live.or_else(|| page.failed.iter().find(|r| r.id == id));
            match run {
                Some(run) if app.works.split && app.doc.node(&run.node).is_some() => {
                    let node = run.node.clone();
                    if lead::panel(app).is_some() { lead::close(app); }
                    app.view_node(&node);
                }
                Some(run) if app.doc.node(&run.node).is_some() => app.navigate(Space::Canvas, NavTarget::Node(run.node.clone())),
                Some(run) if live.is_some() && !run.transcript.is_empty() => app.factory_output(page.id.clone(), Some(id), 0),
                Some(run) => {
                    let lines = health::facts(run, data::now(app));
                    info(app, "Run", lines);
                }
                None => app.notify("This run has ended.", false),
            }
        }
        Action::ViewNode(node) if app.doc.node(&node).is_some() => app.navigate(Space::Canvas, NavTarget::Node(node)),
        Action::ViewNode(_) => app.notify("Its box is no longer on this canvas.", false),
        Action::GoTasks(id) => app.navigate(Space::Tasks, NavTarget::Todo(id)),
        Action::OpenNote(path) => app.navigate(Space::Notebook, NavTarget::Note(path)),
        Action::OpenProof(target) => app.open_link(&target),
        Action::OpenReport(id) => app.report_action(ReportAction::Open(id)),
        Action::OpenPassage { id, passage, width } => app.open_report_passage(&id, passage, width),
        Action::MarkRead(ids) => app.report_action(ReportAction::MarkRead(ids)),
        Action::NoteFacts(id) => note_facts(app, &id),
        Action::Difference(id) => {
            if let Some(need) = data::current(app).and_then(|p| p.need(&id)) {
                let lines = need.difference.clone();
                info(app, "The difference", lines);
            }
        }
        Action::Say(text) => app.notify(text, false),
        Action::Add => add(app),
        Action::Connect(group) => app.modals.push(Modal::Works(Box::new(Dialog::Connect(forms::Connect { group, top: 0, read: String::new(), sel: 1 })))),
        Action::View { working } => {
            if !app.works.chat_side { tell::chat_mode(app, false); }
            app.works.working = working;
            app.works.custom_view.clear();
            app.works.native = false;
            if app.works.target.as_ref().is_some_and(|(s, _)| *s == Screen::Overview) {
                app.works.target = None;
            }
            app.works.scroll.insert(Screen::Overview, 0);
            app.works.selected.remove(&Screen::Overview);
            app.works.button = None;
        }
        Action::CustomView(id) => {
            if app.works.screen != Screen::Overview || !app.works.reading.is_empty() {
                run(app, overview::show(Screen::Overview,""));
            }
            app.works.working = true;
            app.works.custom_view = id;
            app.works.scroll.insert(Screen::Overview, 0);
            app.works.selected.remove(&Screen::Overview);
            app.works.button = None;
        }
        Action::LeadStart => lead::start(app, None),
        Action::AskLead => {
            run(app, Action::LeadPanel(true));
            run(app, Action::TellStart(Some(TellKind::Chat)));
        }
        Action::LeadStop => lead::stop(app),
        Action::LeadFind => if let Some(id) = lead::panel(app) {
            app.modals.push(Modal::Prompt(crate::dialogs::Prompt { title: "Find in terminal".into(), hint: "Search the current terminal screen".into(), input: Default::default(), purpose: crate::dialogs::PromptPurpose::FindLead(id.into()) }));
        },
        Action::LeadContext => {
            let key = tell::topic(app);
            app.works.pinned_context.remove(&key);
            if !app.works.no_context.remove(&key) { app.works.no_context.insert(key); }
            else { lead::pin(app); }
            run(app, Action::TellStart(Some(TellKind::Chat)));
        }
        Action::LeadPreview => info(app, "Preview text", lead::plain(app).split('\n').map(str::to_owned).collect()),
        Action::LeadCopy => app.copy_to_clipboard(&lead::plain(app)),
        Action::LeadReference => {
            run(app, Action::TellStart(Some(TellKind::Chat)));
            tell::text(app, if app.works.tell.input.text.is_empty() { "@" } else { " @" });
        }
        Action::Threads => threads::menu(app),
        Action::ThreadActivity => threads::activity(app),
        Action::Thread(id) => threads::select(app, id),
        Action::NewThread(fork) => threads::new(app, fork),
        Action::LeadPanel(open) => {
            app.works.chat_side = open;
            tell::chat_mode(app, open);
            app.works.tell.active = open;
            if open { app.set_focus(Focus::Canvas); }
            lead::focus(app);
            app.works.button = None;
        }
        Action::PointAt(prefix) => {
            run(app, Action::AskLead);
            run(app, Action::LeadInput(prefix));
        }
        Action::LeadInput(prefix) => {
            tell::destination(app, TellKind::Chat);
            if app.works.tell.input.text.is_empty() {
                app.works.tell.input.set(&prefix);
                app.works.tell.kind = canvas_model::works::TellKind::Chat;
                app.works.tell.active = true;
                app.set_focus(Focus::Canvas);
            } else { app.notify("Finish the current draft first.", false); }
        }
        Action::Chat(open) => {
            app.works.chat_side = false;
            if open && data::current(app).is_none_or(|f| f.chat.agent.is_empty()) { return; }
            tell::chat_mode(app, open);
            if lead::id(app).is_some() {
                app.works.button = None;
                app.works.tell.active = open;
                app.set_focus(Focus::Canvas);
                lead::focus(app);
                return;
            }
            app.works.screen = Screen::Overview;
            app.works.native = false;
            app.works.button = None;
            app.works.scroll.insert(Screen::Overview, 0);
            app.works.selected.remove(&Screen::Overview);
            app.works.tell.active = open;
            if open { app.set_focus(Focus::Canvas); }
        }
        Action::NextNeed => needs::next(app),
        Action::NeedMore(id, rev) => {
            let key = (id, rev);
            app.works.expanded_need = (app.works.expanded_need.as_ref() != Some(&key)).then_some(key);
            app.works.button = None;
        }
        Action::WorkSource(source) => {
            app.works.work_source = source;
            app.works.target = None;
            app.works.button = None;
            for screen in [Screen::Needs, Screen::Queue, Screen::Goals] {
                app.works.chosen.remove(&screen);
                app.works.selected.remove(&screen);
                app.works.scroll.remove(&screen);
            }
        }
        Action::Feedback(post) => {
            if ready(app) && let Some(page) = data::current(app).filter(|p| p.feedback_enabled) {
                let mut draft = forms::Form::feedback(post);
                draft.describe_reply(page);
                form(app, draft);
            }
        }
        Action::FeedbackSearch => form(app, forms::Form::feedback_search(&app.works.feedback_search)),
        Action::FeedbackRead(id) => {
            if let Some(t) = data::current(app).filter(|p| p.feedback_enabled).and_then(|p| p.feedback.iter().find(|t| t.id == id && t.abridged)) {
                data::send(app, Op::FeedbackRead { factory, id, rev: t.rev });
            }
        }
        Action::FeedbackSelect(id) => {
            app.works.selected.insert(Screen::Feedback, id);
            app.works.reveal = true;
            app.works.button = None;
        }
        Action::FeedbackFilter(filter) => {
            app.works.feedback_filter = filter;
            feedback::reset(app);
        }
        Action::AskItem(item) => feedback::ask(app, &item),
        Action::ReaderFeedback { factory, item, passage, ask } => feedback::open(app, factory, *item, passage, ask),
        Action::TellStart(_) | Action::TellKind(_) if !app.works.reading.is_empty() && lead::id(app).is_none() => run(app, Action::LeadPanel(true)),
        Action::TellStart(_) => {
            if data::current(app).is_none() {
                return app.notify("Choose a factory first.", false);
            }
            app.set_focus(Focus::Canvas);
            app.works.tell.active = true;
            tell::destination(app, TellKind::Chat);
        }
        Action::TellKind(_) => tell::destination(app, TellKind::Chat),
        Action::TellSend => tell::submit(app),
        Action::Answer { need, rev, choice, sure } => needs::give(app, &need, rev, choice, sure),
        Action::AnswerLines { list, lines, choice, sure } => needs::give_lines(app, &list, lines, choice, sure),
        Action::AskBack(need) => {
            let title = data::current(app).and_then(|p| p.need(&need)).map(|n| n.title.clone()).unwrap_or_default();
            form(app, forms::Form::ask_back(&need, &title));
        }
        Action::NeedNote(need) => {
            let note = app.works.notes.get(&forms::of(&factory, &need)).cloned().unwrap_or_default();
            form(app, forms::Form::need_note(&need, &note));
        }
        Action::Reopen(need) => {
            data::send(app, Op::Reopen { factory, need });
        }
        Action::Propose { todo, accept } => {
            if ready(app) {
                let op = if accept { TodoOp::Accept { id: todo.clone(), status: None } } else { TodoOp::Decline { id: todo.clone(), reason: None } };
                data::send_todo(app, &factory, &todo, op);
            }
        }
        Action::Good(todo) => {
            if ready(app) {
                data::send_todo(app, &factory, &todo, TodoOp::Verdict { id: todo.clone(), verdict: VerdictKind::Good, comment: None, rev: data::current(app).and_then(|p| rev_of(p, &todo)) });
            }
        }
        Action::NotRight(todo) => {
            if ready(app) {
                let title = data::current(app).map(|p| title_of(p, &todo)).unwrap_or_default();
                let rev = data::current(app).and_then(|p| rev_of(p, &todo));
                form(app, forms::Form { rev, ..forms::Form::not_right(&todo, &title) });
            }
        }
        Action::GoodAsk(group) => {
            if ready(app) {
                finished::ask(app, &group);
            }
        }
        Action::QuietOpen => {
            app.works.quiet_open = !app.works.quiet_open;
            app.works.target = None;
            app.works.selected.insert(Screen::Needs, finished::QUIET.into());
            app.works.chosen.insert(Screen::Needs, finished::QUIET.into());
        }
        Action::GoodMany { factory, todos } => finished::send(app, &factory, todos),
        Action::FinishedFilter { clear: true } => filter_finished(app, queue::Filter::default()),
        Action::FinishedFilter { clear: false } => {
            if let Some(filter) = finished::filter_form(app) {
                form(app, filter);
            }
        }
        Action::StartRound => {
            let label = data::current(app).map(calm::round_label).unwrap_or_default();
            form(app, forms::Form::round(&label));
        }
        Action::AddNote(round) => {
            let of = data::current(app).and_then(|p| p.rounds.iter().find(|r| r.id == round));
            let build = app.works.builds.get(&forms::of(&factory, &round)).cloned().or_else(|| of.map(|r| r.notes.last().map_or(&r.build, |n| &n.build).clone())).unwrap_or_default();
            form(app, forms::Form::note(&round, &build));
        }
        Action::EndRound(round) => {
            let Some(open) = data::current(app).and_then(|p| p.rounds.iter().find(|r| r.id == round)).map(|r| r.notes.iter().filter(|n| n.state != NoteState::Accepted).count()) else { return };
            let line = match open {
                0 => "Each note has your verdict.".to_owned(),
                1 => "1 note has no verdict. It becomes a normal request.".into(),
                n => format!("{n} notes have no verdict. They become normal requests."),
            };
            confirm(app, forms::Confirm::new("End this round?", vec![line], "End round", Action::Send(Op::RoundEnd { factory, round })));
        }
        Action::Undo(handled) => {
            if ready(app) {
                data::send(app, Op::Undo { factory, handled });
            }
        }
        Action::Loop { id, act } => loops::act(app, &id, act),
        Action::LoopResult { id, at_ms } => {
            if app.works.screen != Screen::Loops || app.works.selected.get(&Screen::Loops) != Some(&id) {
                run(app, overview::show(Screen::Loops, &id));
            }
            app.works.loop_result = Some((id, at_ms));
            app.works.button = None;
        }
        Action::LoopFeedback(id) => {
            let name = data::current(app).and_then(|p| p.loops.iter().find(|l| l.id == id)).map(|l| l.name.clone()).unwrap_or_default();
            form(app, forms::Form::loop_feedback(&id, &name));
        }
        Action::NewGoal => goals::new_goal(app),
        Action::PinTile { tile, on } => {
            data::send(app, Op::PinTile { factory, tile, on });
        }
        Action::Control(act) => {
            data::send(app, Op::Control { factory, act });
        }
        Action::StopNow(sure) => health::stop_now(app, sure),
        Action::Send(op) => {
            data::send(app, op);
        }
        Action::Grant { need, rev } => needs::grant(app, &need, rev),
        Action::TakeOver => {
            if ready(app) {
                form(app, forms::Form::take_over());
            }
        }
        Action::EndStanding(id) => {
            if ready(app) {
                data::send(app, Op::Standing { factory, id, act: StandingAct::End });
            }
        }
        Action::QueueAsk { bulk, group } => {
            if ready(app) {
                queue::ask(app, bulk, group.as_deref());
            }
        }
        Action::QueueMany { ids, act } => {
            queue::send(app, &factory, &ids, &act);
        }
        Action::QueueFilter { clear: true } => {
            app.works.queue = queue::Filter::default();
            app.works.scroll.remove(&Screen::Queue);
        }
        Action::QueueFilter { clear: false } => {
            if let Some(filter) = queue::filter_form(app) {
                form(app, filter);
            }
        }
        Action::BudgetAsk(agent) => {
            let mode = data::current(app).and_then(|p| p.health.budgets.iter().find(|b| b.agent == agent)).map(|b| b.mode).unwrap_or_default();
            form(app, forms::Form::budget(&agent, mode));
        }
        Action::ClaimAsk(id) => {
            let name = data::current(app).and_then(|p| p.resources.iter().find(|r| r.id == id)).map_or_else(|| id.clone(), |r| r.name.clone());
            form(app, forms::Form::claim(&id, &name));
        }
        Action::DisconnectAsk => health::disconnect(app),
        Action::ReadAnswer(id) => read_answer(app, &id),
        Action::Example { group, id } => examples::ask(app, group, id),
    }
}

/// A line of a screen's list, whose detail stands beside it.
fn is_listed(page: &FactoryPage, screen: Screen, id: &str) -> bool {
    match screen {
        Screen::Needs => page.need(id).is_some() || page.answered.iter().any(|a| id.strip_prefix("answered:") == Some(&a.id)) || id == finished::QUIET && !page.quiet.is_empty() || page.ready.iter().chain(&page.quiet).any(|r| id.strip_prefix("ready:") == Some(&r.id)),
        Screen::Goals => page.goals.iter().any(|g| g.id == id),
        Screen::Loops => page.loops.iter().any(|l| l.id == id),
        _ => false,
    }
}

/// What was opened on this screen is not in its list.
fn missing(app: &App, page: &FactoryPage, screen: Screen) -> bool {
    let line = |item: &str| screen == Screen::Needs && item.strip_prefix("line:").is_some_and(|id| page.list_of(id).is_some());
    app.works.target.as_ref().is_some_and(|(s, item)| *s == screen && app.works.selected.get(&screen) == Some(item) && !is_listed(page, screen, item) && !line(item))
}

/// Presses the button that `is` names, for a key. Only a button that is on
/// the screen counts: the person saw it, and all that stands before it.
fn press(app: &mut App, subject: &str, is: impl Fn(&Action) -> bool) {
    if let Some(why) = data::current(app).and_then(|p| data::off(app, p)) {
        return app.notify(why, true);
    }
    if !data::busy(app, subject).is_empty() {
        return;
    }
    let Some((action, line)) = app.works.drawn.buttons.iter().find(|(a, _)| is(a)).cloned() else {
        return if looks_only(app) { app.notify(NOT_HERE, true) } else { app.notify("The page changed. Look again.", false) };
    };
    let (screen, height) = (app.works.screen, app.works.drawn.height);
    let top = app.works.scroll.get(&screen).copied().unwrap_or(0);
    if !(top..top + height).contains(&line) {
        app.works.scroll.insert(screen, (line + 1).saturating_sub(height));
        return app.notify("Read it to its end first.", false);
    }
    run(app, action);
}

/// The line whose detail shows (`None`: the first).
fn chosen(app: &App, page: &FactoryPage, screen: Screen) -> Option<String> {
    let works = &app.works;
    [works.selected.get(&screen), works.chosen.get(&screen)].into_iter().flatten().find(|id| is_listed(page, screen, id)).cloned()
}

/// The page is of now, and did not move a moment ago: a press is for what
/// the person saw. Else it says why not.
fn ready(app: &mut App) -> bool {
    if let Some(why) = data::current(app).and_then(|p| data::off(app, p)) {
        app.notify(why, true);
        return false;
    }
    if data::moved(app) {
        app.notify("The page changed. Look again.", false);
        return false;
    }
    true
}

/// Other finished work shows: the lists begin at their first line again.
fn filter_finished(app: &mut App, filter: queue::Filter) {
    app.works.finished = filter;
    app.works.target = None;
    for screen in [Screen::Needs, Screen::Round] {
        app.works.selected.remove(&screen);
        app.works.chosen.remove(&screen);
        app.works.scroll.remove(&screen);
    }
}

/// The title of finished work (a todo).
fn title_of(page: &FactoryPage, todo: &str) -> String {
    let note = page.rounds.iter().flat_map(|r| &r.notes).find(|n| n.todo == todo).map(|n| &n.words);
    note.or_else(|| page.ready.iter().chain(&page.quiet).find(|r| r.id == todo).map(|r| &r.title)).or_else(|| page.needs.iter().find(|n| n.todo == todo).map(|n| &n.title)).cloned().unwrap_or_default()
}

/// The todo as this page shows it: a verdict is for that, not for a later one.
pub(crate) fn rev_of(page: &FactoryPage, todo: &str) -> Option<u64> {
    let note = page.rounds.iter().flat_map(|r| &r.notes).find(|n| n.todo == todo).map(|n| n.rev);
    let ready = || page.ready.iter().chain(&page.quiet).find(|r| r.id == todo).map(|r| r.rev);
    let need = || page.needs.iter().find(|n| n.todo == todo && n.kind == canvas_model::works::NeedKind::Review).map(|n| n.rev);
    note.or_else(ready).or_else(need).filter(|rev| *rev > 0)
}

fn note_facts(app: &mut App, id: &str) {
    app.works.selected.insert(Screen::Round, id.to_owned());
    let Some(note) = data::current(app).and_then(|p| p.rounds.iter().flat_map(|r| &r.notes).find(|n| n.id == id)) else { return };
    let mut lines = vec![note.words.clone(), String::new(), format!("{} {}", note.state.glyph(), note.state.word())];
    for (name, text) in [("Try", &note.try_it), ("Stage", &note.stage), ("Build", &note.build), ("Picture", &note.picture), ("Request", &note.todo)] {
        if !text.is_empty() {
            lines.push(format!("{name}: {text}"));
        }
    }
    info(app, "Your note", lines);
}

/// A question in the person's words, and all of its answer.
fn read_answer(app: &mut App, id: &str) {
    let Some(page) = data::current(app) else { return };
    let found = page.requests.iter().find(|r| r.id == id).and_then(|r| Some((if r.words.is_empty() { &r.title } else { &r.words }, r.answer.as_ref()?)));
    let Some((words, answer)) = found else { return app.notify("The page changed. Look again.", false) };
    let mut lines = vec![format!("You asked: {words}"), String::new()];
    lines.extend(answer.text.lines().map(str::to_owned));
    lines.extend([String::new(), format!("An agent said it {} ago.", crate::paths::format_age(answer.at_ms, data::now(app)))]);
    info(app, "The answer", lines);
}

/// The file of the shown group waits for its approval, or how to make one.
fn add(app: &mut App) {
    let group = data::current(app).filter(|p| p.source == canvas_model::works::PageSource::Group).map(|p| p.group.clone());
    if let Some(group) = group.filter(|g| forms::unconnected(app, g).is_some()) {
        return run(app, Action::Connect(group));
    }
    let lines = [
        "A factory is a group whose agents work without you.",
        "",
        "1. Make a group on the canvas and give it a folder.",
        "2. Tell an agent in that group: \"Make this group a factory.\"",
        "3. The agent writes .canvas/factory.yaml in the folder. This page then shows what may run, and asks you before anything starts.",
        "",
        "Or copy an example: open the page of the group and press its name.",
    ];
    info(app, "Add a factory", lines.map(str::to_owned).to_vec());
}

/// Views a factory at a place that something leads to (a link on the page,
/// the canvas's box of a group, the inbox). Starts nothing.
pub fn open_target(app: &mut App, factory: &str, target: &PageTarget) {
    if app.works.factory(factory).is_none() {
        return app.notify("That factory is not on this canvas any more.", false);
    }
    let (screen, item) = match target {
        PageTarget::Todo { id } => return app.navigate(Space::Tasks, NavTarget::Todo(id.clone())),
        PageTarget::Loop { id } => (Screen::Loops, id.clone()),
        PageTarget::Goal { id } => (Screen::Goals, id.clone()),
        // A thread stands there with its newest report.
        PageTarget::Report { id } => (Screen::Outbox, app.reports.threads().into_iter().find(|t| t.ids.contains(id)).map_or_else(|| id.clone(), |t| t.latest.id)),
        PageTarget::Run { id } => (Screen::Health, format!("run:{id}")),
        PageTarget::Health => (Screen::Health, String::new()),
        PageTarget::None | PageTarget::Unknown => (Screen::Overview, String::new()),
    };
    app.navigate(Space::Works, NavTarget::Works { factory: factory.to_owned(), screen, item });
}

/// A press on one of the module's hits.
pub fn click(app: &mut App, hit: Hit, mouse: MouseEvent) {
    if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
        let Hit::Do(action) = hit;
        app.works.tell.active &= matches!(action, Action::TellStart(_) | Action::TellKind(_) | Action::TellSend);
        app.works.button = None;
        run(app, action);
    }
    app.needs_draw = true;
}

/// Shows a place of the page (the space is already switched; no history).
pub fn open(app: &mut App, target: NavTarget) {
    match target {
        NavTarget::Works { factory, screen, item } => {
            app.works.reading.clear();
            if !factory.is_empty() && app.works.page.is_some() && app.works.factory(&factory).is_none() {
                return app.notify("That factory is not on this canvas any more.", false);
            }
            if !app.works.chat_side || (!factory.is_empty() && factory != app.works.factory) {
                app.works.chat_side = false;
                tell::chat_mode(app, false);
            }
            if !factory.is_empty() && factory != app.works.factory {
                // Lines and scrolling of another factory mean nothing here,
                // and what was typed for it stays with it.
                app.works.selected.clear();
                app.works.work_source.clear();
                app.works.expanded_need = None;
                app.works.loop_result = None;
                app.works.custom_view.clear();
                app.works.sel_at.clear();
                app.works.chosen.clear();
                app.works.scroll.clear();
                app.works.queue = queue::Filter::default();
                app.works.finished = queue::Filter::default();
                app.works.quiet_open = false;
                tell::switch_factory(app, factory);
            }
            if !item.is_empty() && screen != app.works.screen { app.works.work_source.clear(); }
            app.works.screen = screen;
            app.works.native = false;
            app.works.button = None;
            app.works.target = (!item.is_empty()).then(|| (screen, item.clone()));
            if !item.is_empty() {
                app.works.selected.insert(screen, item);
                app.works.reveal = true;
            }
        }
        NavTarget::Group(group) => {
            if let Some(key) = app.works.page.as_ref().and_then(|p| p.factories.iter().find(|f| f.group == group)).map(|f| f.id.clone()) {
                return open(app, NavTarget::Works { factory: key, screen: Screen::Overview, item: String::new() });
            }
        }
        _ => {}
    }
    side::follow(app);
    app.needs_draw = true;
}

/// The sidebar (slot 1 of the activity bar: ▤ FACTORIES).
pub fn draw_side(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    side::draw(app, buf, area);
    None
}

/// Widest text of the calm view and of the queue: what stands at the right of
/// a longer line is hard to find.
const CALM: u16 = 100;

/// The main area: the page, and "tell the factory" in its last two rows.
pub fn draw_main(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    let tell = if lead::panel(app).is_some() { 0 } else { tell::height(app, area) };
    let page = Rect { height: area.height - tell, ..area };
    let calm = app.works.screen == Screen::Queue || app.works.screen == Screen::Overview && !app.works.working;
    let width = if calm { page.width.min(CALM) } else { page.width };
    let rows = page_rows(app, width).fit(page.height as usize);
    let area_of_rows = Rect { x: page.x + (page.width - width) / 2, width, ..page };
    rows::draw(app, buf, area_of_rows, &rows);
    pages::after(app, area_of_rows);
    if tell == 0 {
        return None;
    }
    tell::draw(app, buf, Rect { y: page.bottom(), height: tell, ..area })
}

/// The page as text, `width` cells wide (`atelier factory preview`, tests).
pub fn text(app: &App, width: u16) -> Vec<String> {
    let rows = page_rows(app, width);
    if width < overview::NORMAL { rows.fit(0).into_lines() } else { rows.into_lines() }
}

/// The screen shown: its first lines, then the rest, dimmed under "what it
/// said" while that is not of now.
fn page_rows(app: &App, width: u16) -> rows::Rows {
    if app.works.chat_side && lead::id(app).is_none() && let Some(page) = data::current(app) {
        let side = (width / 3).max(38).min(width);
        let (mut head, body) = tell::conversation(app, page, side);
        head.append(body);
        if width < 100 { return head; }
        return rows::columns(main_rows(app, width - side - 2), head, 2);
    }
    main_rows(app, width)
}

fn main_rows(app: &App, width: u16) -> rows::Rows {
    let Some(page) = data::current(app).filter(|_| data::condition(app) != data::Condition::NoFactory) else { return no_page(app, width) };
    let working = app.works.working;
    let (mut head, mut body) = match app.works.screen {
        Screen::Overview if app.works.chat_open && !app.works.chat_side => tell::conversation(app, page, width),
        Screen::Overview if working => (overview::working_head(app, page, width), overview::working(app, page, width)),
        Screen::Overview => (overview::calm_head(app, page, width), overview::calm(app, page, width)),
        Screen::Round => (round::head(app, page, width), round::rows(app, page, width)),
        Screen::Needs => (needs::head(app, page, width), needs::rows(app, page, width)),
        Screen::Goals => (goals::head(app, page, width), goals::rows(app, page, width)),
        Screen::Queue => (queue::head(app, page, width), queue::rows(app, page, width)),
        Screen::Loops => (loops::head(app, page, width), loops::rows(app, page, width)),
        Screen::Rules => (rules::head(app, page, width), rules::rows(app, page, width)),
        Screen::Outbox => (outbox::head(app, page, width), outbox::rows(app, page, width)),
        Screen::Health => (health::head(app, page, width), health::rows(app, page, width)),
        Screen::Feedback => feedback::rows(app, page, width),
    };
    if !page.work_sources.is_empty() && matches!(app.works.screen, Screen::Needs | Screen::Goals | Screen::Queue) {
        let ids: Vec<&str> = match app.works.screen {
            Screen::Goals => page.goals.iter().map(|g| g.id.as_str()).collect(),
            Screen::Needs => page.needs.iter().map(|n| n.id.as_str()).collect(),
            _ => page.queue.iter().map(String::as_str).collect(),
        };
        let buttons = [("", "All"), ("owner", "Owner"), ("factory", "Factory"), ("imported", "Imported")].into_iter().map(|(key, name)| {
            let counts = match app.works.screen {
                Screen::Queue => Some(&page.queue_counts),
                Screen::Needs => Some(&page.need_counts),
                _ => None,
            };
            let count = match counts.filter(|c| !c.is_empty()) {
                Some(c) if key.is_empty() => c.values().sum::<u32>() as usize,
                Some(c) => c.get(key).copied().unwrap_or_default() as usize,
                None => ids.iter().filter(|id| key.is_empty() || page.work_sources.get(**id).is_some_and(|s| s == key)).count(),
            };
            let mark = if app.works.work_source == key { "• " } else { "" };
            rows::Button::new(&format!("{mark}{name} {count}"), Action::WorkSource(key.into()))
        }).collect();
        head.buttons(buttons);
    }
    if page.feedback_enabled && (!app.works.chat_open || app.works.chat_side) {
        if app.works.screen == Screen::Overview && !working {
            head.buttons(feedback::buttons(page, feedback::brief(page)));
        } else if matches!(app.works.screen, Screen::Needs | Screen::Loops | Screen::Queue) && let Some(item) = feedback::selected(app, page) {
            head.buttons(feedback::buttons(page, item));
        }
    }
    let off = data::off(app, page);
    if page.chat.terminal {
        head.buttons(vec![rows::Button::new("Ask about this →", Action::AskLead), rows::Button::new("Threads", Action::Threads), rows::Button::new("+ New thread", Action::NewThread(false))]);
    } else if !app.works.chat_open && !page.chat.agent.is_empty() {
        head.buttons(vec![rows::Button::new("Talk to the lead", Action::Chat(true)), rows::Button::new("Factory chat · side panel", Action::LeadPanel(true))]);
    } else if let Some(id) = lead::panel(app) {
        head.buttons(lead::buttons(app, id));
    }
    split::selection(app, page, &mut head);
    if off.is_some() && app.works.screen != Screen::Overview {
        // The other screens say it too: none of them is of now.
        let (headline, _) = data::trouble(app, page).unwrap_or_else(|| (calm::calm(page, data::now(app)).headline, String::new()));
        head.text(&headline, bold(ATTENTION));
    }
    let unread = app.works.screen == Screen::Outbox && app.reports.inbox.is_none();
    if let Some((_, item)) = app.works.target.as_ref().filter(|(s, item)| *s == app.works.screen && app.works.selected.get(s) == Some(item) && !unread)
        && !body.has(item)
        && !head.has(item)
    {
        head.text("? What you opened is not on this page now.", bold(ATTENTION));
    }
    if matches!(data::condition(app), data::Condition::Offline { .. } | data::Condition::Elsewhere { .. } | data::Condition::Waiting) {
        head.disarm(off.unwrap_or("There is no connection."));
    }
    if let Some(why) = off.filter(|_| app.works.screen == Screen::Round) {
        // The factory's own controls (Health, the working view) stay.
        head.disarm(why);
    }
    if looks_only(app) {
        head.text(LOOK_ONLY, fg(ATTENTION));
        head.refuse(NOT_HERE, |action| refused(app, action));
        body.refuse(NOT_HERE, |action| refused(app, action));
    }
    head.gap();
    if let Some(why) = off {
        head.heading(&data::said(app, page), None, None);
        body.quiet(why);
    }
    head.append(body);
    head
}

/// The states with no page to show.
fn no_page(app: &App, width: u16) -> rows::Rows {
    use data::Condition;
    let (headline, more) = match data::condition(app) {
        Condition::Offline { stopped: true, .. } => ("◌ The service is stopped.", "▶ Start service is in the toolbar."),
        Condition::Offline { .. } => ("◌ No connection.", "The page comes when the service answers."),
        Condition::Elsewhere { .. } => ("◌ The service shows another canvas.", "Another window opened it."),
        Condition::Waiting => ("◌ Waiting for the service…", ""),
        Condition::OldService => ("This service has no factory page.", "Update it: toolbar, ⟳ Update service."),
        Condition::NoFactory | Condition::Shown => ("No factory yet.", "A factory is a group whose agents work without you."),
    };
    let mut rows = rows::Rows::new(width);
    rows.title("Factory", Vec::new());
    rows.gap();
    rows.text(headline, bold(if headline.starts_with('◌') { ATTENTION } else { TEXT }));
    if !more.is_empty() {
        rows.text(more, fg(GRAY));
    }
    if matches!(data::condition(app), Condition::NoFactory | Condition::Shown) {
        rows.gap();
        rows.buttons(vec![rows::Button::new("Add a factory", Action::Add).primary()]);
    }
    rows
}

/// Draws a dialog; registers its hits with `ctx.hit`. Returns its rectangle
/// and text cursor.
pub fn draw_dialog(app: &mut App, buf: &mut Buffer, screen: Rect, dialog: &Dialog, ctx: &mut Ctx) -> (Rect, Option<(u16, u16)>) {
    forms::draw(app, buf, screen, dialog, ctx)
}

/// A key in one of the module's dialogs.
pub fn dialog_key(app: &mut App, dialog: &mut Dialog, key: KeyEvent) -> Outcome {
    forms::key(app, dialog, key)
}

/// A mouse event while one of the module's dialogs is on top.
pub fn dialog_mouse(app: &mut App, dialog: &mut Dialog, mouse: MouseEvent, hit: Option<crate::dialogs::Hit>) -> Outcome {
    forms::mouse(app, dialog, mouse, hit)
}

/// Pasted or IME text while one of the module's dialogs is on top.
pub fn dialog_text(app: &mut App, dialog: &mut Dialog, text: &str) {
    forms::text(app, dialog, text);
}

/// A key while the module has the keyboard; false leaves it to the global keys.
pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    if key.kind == crate::input::KeyEventKind::Release {
        return false;
    }
    if matches!(key.code, KeyCode::Char('l' | 'L')) && key.modifiers == Modifiers::CONTROL && tell::available(app) {
        run(app, Action::TellStart(Some(TellKind::Chat)));
        app.needs_draw = true;
        return true;
    }
    let handled = match app.focus {
        // A click in the sidebar gives it the keyboard; the page beside it still
        // shows, so its letters and digits act there too. The rest (the arrows,
        // Space, Tab, Esc) is the sidebar's or global.
        Focus::Sidebar => side::key(app, &key) || (matches!(key.code, KeyCode::Char(c) if c != ' ') && page_key(app, &key)),
        _ if app.works.tell.active => tell::key(app, &key),
        _ => page_key(app, &key),
    };
    if handled {
        app.needs_draw = true;
    }
    handled
}

/// A key on the page. Only the named keys of buttons act; the arrows, Enter
/// and Tab view and move.
fn page_key(app: &mut App, key: &KeyEvent) -> bool {
    if key.modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT) {
        return false;
    }
    let screen = app.works.screen;
    let page = app.works.drawn.height.saturating_sub(1) as i32;
    let judges = matches!(screen, Screen::Round | Screen::Needs);
    match key.code {
        KeyCode::Char(c @ ('i' | 'I' | 'a' | 'A')) => feedback::key(app, c.eq_ignore_ascii_case(&'a')),
        KeyCode::Char('s' | 'S') => run(app, Action::Split(app.works.factory.clone())),
        KeyCode::Char('h' | 'H') => app.works.native = !app.works.native,
        KeyCode::Char('c' | 'C') => run(app, Action::Chat(true)),
        KeyCode::Left | KeyCode::Right if screen == Screen::Loops => loops::browse(app, key.code == KeyCode::Right),
        KeyCode::Esc if app.works.chat_side => run(app, Action::LeadPanel(false)),
        KeyCode::Esc if app.works.chat_open => run(app, Action::Chat(false)),
        KeyCode::Esc if !app.works.reading.is_empty() => app.works.reading.clear(),
        KeyCode::Up => step(app, -1),
        KeyCode::Down => step(app, 1),
        KeyCode::PageUp => scroll_by(app, -page),
        KeyCode::PageDown => scroll_by(app, page),
        KeyCode::Home => {
            app.works.scroll.insert(screen, 0);
        }
        KeyCode::End => {
            app.works.scroll.insert(screen, app.works.drawn.lines);
        }
        KeyCode::Enter => {
            let open = app.works.selected.get(&screen).and_then(|id| app.works.drawn.places.iter().find(|p| p.id == *id)).and_then(|p| p.open.clone());
            if let Some(action) = open {
                run(app, action);
            }
        }
        KeyCode::Tab => tab(app, 1),
        KeyCode::BackTab => tab(app, -1),
        KeyCode::Char(' ') => {
            if let Some((action, _)) = app.works.button.and_then(|b| app.works.drawn.buttons.get(b)).cloned() {
                run(app, action);
            }
        }
        KeyCode::Char('/') => run(app, Action::TellStart(None)),
        KeyCode::Char('n' | 'N') => run(app, Action::NextNeed),
        KeyCode::Char('v' | 'V') => run(app, Action::View { working: !app.works.working }),
        KeyCode::Char('f' | 'F') if screen == Screen::Queue => run(app, Action::QueueFilter { clear: false }),
        KeyCode::Char('f' | 'F') if screen == Screen::Feedback => run(app, Action::FeedbackSearch),
        KeyCode::Char('f' | 'F') if app.works.drawn.buttons.iter().any(|(a, _)| *a == Action::FinishedFilter { clear: false }) => run(app, Action::FinishedFilter { clear: false }),
        KeyCode::Char(c @ '1'..='4') if screen == Screen::Needs => needs::digit(app, c as u8 - b'1'),
        KeyCode::Char(c @ ('g' | 'G' | 'b' | 'B')) if judges => match round::ready_todo(app) {
            Some(todo) => {
                let action = if c.eq_ignore_ascii_case(&'g') { Action::Good(todo.clone()) } else { Action::NotRight(todo.clone()) };
                press(app, &todo, |a| *a == action);
            }
            None => app.notify("The selected line is not ready for a verdict.", false),
        },
        KeyCode::Esc if app.works.button.is_some() => app.works.button = None,
        KeyCode::Esc if screen != Screen::Overview => run(app, Action::Show { factory: String::new(), screen: Screen::Overview, item: String::new() }),
        _ => return false,
    }
    if matches!(key.code, KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown | KeyCode::Home | KeyCode::End | KeyCode::Tab | KeyCode::BackTab) {
        app.works.native = true;
    }
    true
}

/// The line above or below becomes the selected one; the first time, the
/// first line on screen.
fn step(app: &mut App, by: isize) {
    let screen = app.works.screen;
    app.works.button = None;
    app.works.target = None;
    let places = &app.works.drawn.places;
    let top = app.works.scroll.get(&screen).copied().unwrap_or(0);
    let at = app.works.selected.get(&screen).and_then(|id| places.iter().position(|p| p.id == *id));
    let next = match at {
        Some(at) => at.saturating_add_signed(by).min(places.len().saturating_sub(1)),
        None => places.iter().position(|p| p.top >= top).unwrap_or(0),
    };
    let Some(place) = places.get(next).filter(|_| at != Some(next)) else { return scroll_by(app, by as i32) };
    let id = place.id.clone();
    app.works.selected.insert(screen, id);
    app.works.reveal = true;
}

/// The next button gets the frame; Space presses it.
fn tab(app: &mut App, by: isize) {
    let buttons = &app.works.drawn.buttons;
    if buttons.is_empty() {
        return;
    }
    let next = match app.works.button {
        Some(at) => (at as isize + by).rem_euclid(buttons.len() as isize) as usize,
        None if by > 0 => 0,
        None => buttons.len() - 1,
    };
    let (line, height) = (buttons[next].1, app.works.drawn.height);
    app.works.button = Some(next);
    let top = app.works.scroll.entry(app.works.screen).or_default();
    *top = (*top).clamp((line + 1).saturating_sub(height), line);
}

fn scroll_by(app: &mut App, rows: i32) {
    let top = app.works.scroll.entry(app.works.screen).or_default();
    *top = top.saturating_add_signed(rows as isize);
}

/// A mouse event in the main area or the sidebar.
pub fn on_mouse(app: &mut App, mouse: MouseEvent) {
    let rows = match mouse.kind {
        MouseEventKind::ScrollUp => -3,
        MouseEventKind::ScrollDown => 3,
        _ => return,
    };
    scroll(app, mouse.column, mouse.row, rows);
}

/// Scrolls the sidebar or the page at `(x, y)` by whole `rows` (positive: down).
pub(crate) fn scroll(app: &mut App, x: u16, y: u16, rows: i32) {
    let by = |at: usize| at.saturating_add_signed(rows as isize);
    if crate::paint::rect_contains(app.layout.sidebar, x, y) {
        app.works.side_scroll = by(app.works.side_scroll);
    } else if crate::paint::rect_contains(app.layout.factory_page.unwrap_or(app.layout.canvas), x, y) {
        scroll_by(app, rows);
    }
    app.needs_draw = true;
}

/// A file upload belongs to the selected lead, never to a board draft.
pub(crate) fn lead_target(app: &App) -> Option<String> {
    if app.space != Space::Works || !app.modals.is_empty() || app.works.tell.kind != TellKind::Chat { return None; }
    data::current(app).map(|_| tell::topic(app))
}

pub fn paste_attachment(app: &mut App) -> bool {
    if !wants_picture(app) && (!app.works.tell.active || app.focus != Focus::Canvas || lead_target(app).is_none()) { return false; }
    #[cfg(windows)]
    if let Ok(paths) = crate::clipboard::files() && !paths.is_empty() {
        app.lead_upload(paths);
        return true;
    }
    if !app.platform.clipboard_has_image() { return false; }
    app.lead_upload(Vec::new());
    true
}

pub(crate) fn attach_lead(app: &mut App, factory: &str, paths: &[String]) {
    if lead_target(app).as_deref() != Some(factory) { return app.notify("The lead draft has changed. Attach again.", true); }
    let attached = format!(" [attachments: {}]", serde_json::to_string(paths).unwrap_or_default());
    if app.works.tell.input.text.chars().count() + attached.chars().count() > tell::LONGEST {
        return app.notify("The attachment paths do not fit in this message.", true);
    }
    tell::text(app, &attached);
}

pub(crate) fn uploading(app: &mut App, factory: &str, started: bool) {
    let count = app.works.uploads.entry(factory.into()).or_default();
    if started { *count += 1; } else { *count = count.saturating_sub(1); }
    if *count == 0 { app.works.uploads.remove(factory); }
    app.needs_draw = true;
}

/// IME text or a paste while the module has the keyboard; false: not taken.
pub fn on_text(app: &mut App, text: &str) -> bool {
    let typing = app.works.tell.active && app.focus == Focus::Canvas;
    if typing {
        tell::text(app, text);
        app.needs_draw = true;
    }
    typing
}

/// Every UI pass, in every space: follows the connection.
pub fn tick(app: &mut App) {
    data::tick(app);
    lead::tick(app, Instant::now());
}

/// Go to's factories.
pub fn goto_items(app: &App) -> Vec<GoItem> {
    let Some(page) = &app.works.page else { return Vec::new() };
    let mut items = Vec::new();
    for factory in &page.factories {
        let target = NavTarget::Works { factory: factory.id.clone(), screen: Screen::Overview, item: String::new() };
        items.push(GoItem { label: canvas_model::reports::clean_line(&factory.name, 80), detail: "factory".into(), glyph: Space::Works.glyph(), space: Space::Works, target });
    }
    items
}

/// Where the page is (the navigation history records it when you leave).
pub fn current_target(app: &App) -> NavTarget {
    match data::current(app) {
        Some(factory) => NavTarget::Works { factory: factory.id.clone(), screen: app.works.screen, item: app.works.selected.get(&app.works.screen).cloned().unwrap_or_default() },
        None => NavTarget::None,
    }
}

/// The heading's style of the sidebar's title.
fn title_style(focused: bool) -> ratatui::style::Style {
    bold(if focused { ACCENT } else { GRAY })
}
