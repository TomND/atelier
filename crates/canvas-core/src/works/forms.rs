//! The page's dialogs: a message, a question before something that cannot be
//! undone, a few fields ([`Form`]) and the approval of a factory's file.

use std::collections::BTreeMap;

use canvas_model::todos::{Level, NewTodo, TodoOp, VerdictKind};
use canvas_model::works::feedback::{Note, Reaction, Submission};
use canvas_model::works::{BudgetMode, ControlAct, Op, QueueAct, StandingAct, Unconnected};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::rows::{clean, clean_all, wrap};
use super::{Action, Dialog, data};
use crate::app::App;
use crate::dialogs::{Hit as AppHit, Modal, TextInput};
use crate::input::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use crate::modals::Outcome;
use crate::paint::{ATTENTION, GRAY, MODAL, MUTED, PANEL_HI, TEXT, bold, fg, put, truncate};
use crate::ui_modals::{Ctx, button, centered, field, panel};

/// A question before something that cannot be taken back. Cancel is selected.
#[derive(Clone, Debug, PartialEq)]
pub struct Confirm {
    pub title: String,
    pub lines: Vec<String>,
    pub yes: String,
    pub action: Action,
    /// 0: yes, 1: Cancel, then the choices.
    pub sel: usize,
    /// The first line shown.
    pub top: usize,
    /// The factory it is for: it closes when that one goes away.
    pub factory: String,
    /// Choices above the buttons (`sel` from 2 on).
    pub picks: Vec<Pick>,
    /// What they mean for a standing approval: its ends, and how often.
    pub grant: (Vec<u64>, Vec<u32>),
}

impl Confirm {
    pub fn new(title: &str, lines: Vec<String>, yes: &str, action: Action) -> Confirm {
        Confirm { title: title.into(), lines, yes: yes.into(), action, sel: 1, top: 0, factory: String::new(), picks: Vec::new(), grant: (Vec::new(), Vec::new()) }
    }

    /// A question with how long and how often: `ends` and `times` are what the
    /// words mean, `at` is what is chosen first.
    pub fn granting(self, ends: Vec<(String, u64)>, times: Vec<u32>, at: (usize, usize)) -> Confirm {
        let (words, ends) = ends.into_iter().unzip();
        let often = times.iter().map(|n| if *n == 1 { "1 time in 24 hours".to_owned() } else { format!("{n} times in 24 hours") }).collect();
        let picks = vec![Pick { label: "How long", options: words, at: at.0 }, Pick { label: "At most", options: often, at: at.1 }];
        // The first choice has the keyboard: Enter alone never says yes.
        Confirm { picks, grant: (ends, times), sel: 2, ..self }
    }

    /// The next part that Tab reaches: the choices, then the two buttons.
    fn step(&mut self, back: bool) {
        let order: Vec<usize> = (2..2 + self.picks.len()).chain([0, 1]).collect();
        let at = order.iter().position(|part| *part == self.sel).unwrap_or(0);
        self.sel = order[(at + if back { order.len() - 1 } else { 1 }) % order.len()];
    }

    /// What it does, with the choices of now.
    fn chosen(&self) -> Action {
        let mut action = self.action.clone();
        if let ([long, often], Action::Send(Op::Standing { act: StandingAct::Grant { until_ms, per_day, .. }, .. })) = (self.picks.as_slice(), &mut action) {
            (*until_ms, *per_day) = (self.grant.0.get(long.at).copied().unwrap_or_default(), self.grant.1.get(often.at).copied().unwrap_or_default());
        }
        action
    }
}

/// The row of a pick whose left arrow is pressed: this and its number.
const BACK: usize = 1_000;

/// What a form is for.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// A verdict that says what is wrong (the todo).
    NotRight(String),
    AskBack(String),
    /// The note that goes with the answer to an ask.
    NeedNote(String),
    LoopFeedback(String),
    Feedback(Box<Submission>),
    FeedbackSearch,
    /// A note in a round: words, a picture, the build.
    Note(String),
    Round,
    Goal,
    /// The handover file of another engine.
    TakeOver,
    /// How much of the budget of an agent program it uses, and until when.
    Budget(String),
    /// A resource that the person takes for a time.
    Claim(String),
    /// These todos do not start.
    Hold(Vec<String>),
    /// Which todos of the queue show: the ids of the goals and the boards
    /// that can be chosen.
    /// `finished`: of the finished work instead.
    Filter { finished: bool, goals: Vec<String>, boards: Vec<String> },
}

/// One of some words: Left and Right (or a click) take another one.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub label: &'static str,
    pub options: Vec<String>,
    pub at: usize,
}

impl Pick {
    fn new(label: &'static str, options: &[&str], at: usize) -> Pick {
        Pick { label, options: options.iter().map(|o| (*o).to_owned()).collect(), at }
    }

    fn turn(&mut self, by: isize) {
        self.at = (self.at as isize + by).rem_euclid(self.options.len().max(1) as isize) as usize;
    }
}

/// The modes of a budget, with what each one means.
const MODES: [(BudgetMode, &str); 4] = [
    (BudgetMode::Normal, "Normal: an even use of the week"),
    (BudgetMode::Slow, "Slow: less than normal"),
    (BudgetMode::Turbo, "Turbo: all that is left"),
    (BudgetMode::Hold, "On hold: nothing new starts"),
];

/// How long something is so.
const TIMES: [(&str, u64); 7] = [("for 30 minutes", 30), ("for 1 hour", 60), ("for 2 hours", 120), ("for 4 hours", 240), ("for 12 hours", 720), ("for 1 day", 1_440), ("for 1 week", 10_080)];
/// After [`TIMES`].
const NO_END: &str = "until you change it";
const RESET: &str = "until its limit starts again";

/// The time that is chosen (`None`: another word, after the times).
fn until(now: u64, at: usize) -> Option<u64> {
    TIMES.get(at).map(|(_, minutes)| now + minutes * 60_000)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub label: &'static str,
    pub hint: &'static str,
    pub input: TextInput,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    pub what: What,
    /// The factory it is for, whatever the page shows when it is sent.
    pub factory: String,
    pub title: String,
    pub text: String,
    pub fields: Vec<Field>,
    /// Below the fields.
    pub picks: Vec<Pick>,
    /// A field, then a pick, then the two buttons.
    pub focus: usize,
    pub yes: &'static str,
    pub error: Option<String>,
    /// The todo as it was when this opened, for a verdict.
    pub rev: Option<u64>,
    pub(super) upload: Option<uuid::Uuid>,
}

fn entry(label: &'static str, hint: &'static str, text: &str) -> Field {
    Field { label, hint, input: TextInput::new(text) }
}

impl Form {
    fn new(what: What, title: &str, text: &str, fields: Vec<Field>, yes: &'static str) -> Form {
        Form { what, factory: String::new(), title: title.into(), text: text.into(), fields, picks: Vec::new(), focus: 0, yes, error: None, rev: None, upload: None }
    }

    pub fn not_right(todo: &str, title: &str) -> Form {
        Form::new(What::NotRight(todo.into()), "What is not right?", &clean(title), vec![entry("Not right", "What you saw, and what you want", "")], "Send")
    }

    pub fn ask_back(need: &str, title: &str) -> Form {
        Form::new(What::AskBack(need.into()), "Ask back", &format!("{} The question stays open.", clean(title)), vec![entry("Your question", "", "")], "Send")
    }

    pub fn need_note(need: &str, note: &str) -> Form {
        Form::new(What::NeedNote(need.into()), "Your note", "It goes out with your answer.", vec![entry("Note", "", note)], "Keep it")
    }

    pub fn loop_feedback(id: &str, name: &str) -> Form {
        Form::new(What::LoopFeedback(id.into()), "Tell this loop", &clean(name), vec![entry("Tell it", "For example: less of this", "")], "Send")
    }

    pub fn feedback(post: Box<Submission>) -> Form {
        let (about, note) = match &*post {
            Submission::Start { item, passage, note } => {
                let about = passage.as_ref().map_or_else(|| item.title.clone(), |p| format!("“{}” · {}", p.quote, item.title));
                (about, note)
            }
            Submission::Reply { id, note } => (format!("Reply to {id}"), note),
        };
        let fields = vec![entry("Comment", "What should the lead know?", &note.text), entry("Attach file", "Drop, paste or enter a service path", &note.attachment)];
        let at = match note.reaction { Reaction::Useful => 1, Reaction::NotUseful => 2, _ => 0 };
        let mut form = Form::new(What::Feedback(post), "Feedback", &about, fields, "Send feedback");
        form.picks.push(Pick::new("Reaction", &["✎ Comment", "+ Useful", "− Not useful"], at));
        form
    }

    pub fn describe_reply(&mut self, page: &canvas_model::works::FactoryPage) {
        if let What::Feedback(post) = &self.what && let Submission::Reply { id, .. } = &**post
            && let Some(t) = page.feedback.iter().find(|t| t.id == *id) {
            self.text = format!("Reply · {} · {}", t.item.title, t.notes.last().map_or("", |e| e.note.text.as_str()));
        }
    }

    pub fn feedback_search(query: &str) -> Form {
        Form::new(What::FeedbackSearch, "Search feedback", "Search titles, item IDs, quotes, comments and attachments. Leave empty to clear.", vec![entry("Find", "Words or item ID", query)], "Apply")
    }

    /// A note of a round; `build`: the one of the note before.
    pub fn note(round: &str, build: &str) -> Form {
        let fields = vec![entry("What you see", "One thing, in your words", ""), entry("Picture", "A path; or drop a file here", ""), entry("Build", "The version you try", build)];
        Form::new(What::Note(round.into()), "Add a note", "It becomes a request that goes first.", fields, "Add")
    }

    pub fn round(label: &str) -> Form {
        Form::new(What::Round, &format!("Start: {label}"), "Try the work and write what you see.", vec![entry("Name", "For example: Monday", ""), entry("Build", "The version you try", "")], "Start")
    }

    pub fn goal() -> Form {
        let fields = vec![entry("Goal", "What a person can do then", ""), entry("Done when", "One line that can be proven", ""), entry("and", "", ""), entry("and", "", "")];
        Form::new(What::Goal, "New goal", "Agents work on it. Each line of \"done when\" needs a proof.", fields, "Make the goal")
    }

    pub fn take_over() -> Form {
        let text = "The factory goes on where another engine ended. It is paused after that, and you look at it first.";
        Form::new(What::TakeOver, "Take over from another engine", text, vec![entry("Its handover file", "The path on this computer", "")], "Read it")
    }

    pub fn budget(agent: &str, mode: BudgetMode) -> Form {
        let words = MODES.map(|(_, words)| words);
        let ends: Vec<&str> = TIMES.iter().map(|(words, _)| *words).chain([RESET, NO_END]).collect();
        let at = MODES.iter().position(|(m, _)| *m == mode).unwrap_or(0);
        let picks = vec![Pick::new("Use", &words, at), Pick::new("How long", &ends, ends.len() - 1)];
        Form { picks, ..Form::new(What::Budget(agent.into()), &format!("Budget of {}", clean(agent)), "Work that runs goes on. When the time is over, it is normal again.", Vec::new(), "Set it") }
    }

    pub fn claim(resource: &str, name: &str) -> Form {
        let words = TIMES.map(|(words, _)| words);
        let text = "Agents wait for it until you give it back, or until the time is over. An agent that has it now keeps it to the end of its run.";
        Form { picks: vec![Pick::new("How long", &words, 1)], ..Form::new(What::Claim(resource.into()), &format!("Take “{}” for yourself", clean(name)), text, Vec::new(), "Take it") }
    }

    pub fn hold(ids: Vec<String>, text: &str) -> Form {
        let ends: Vec<&str> = TIMES.iter().map(|(words, _)| *words).chain(["until you release them"]).collect();
        let title = if ids.len() == 1 { "Hold 1 todo".to_owned() } else { format!("Hold {} todos", ids.len()) };
        Form { picks: vec![Pick::new("How long", &ends, ends.len() - 1)], ..Form::new(What::Hold(ids), &title, text, vec![entry("Reason", "Why they wait (you can leave it empty)", "")], "Hold them") }
    }

    /// `goals`, `boards`: (id, name).
    pub fn filter(now: &super::queue::Filter, finished: bool, goals: Vec<(String, String)>, boards: Vec<(String, String)>) -> Form {
        let pick = |label: &'static str, all: &str, list: &[(String, String)], chosen: &str| Pick {
            label,
            options: std::iter::once(all.to_owned()).chain(list.iter().map(|(_, name)| name.clone())).collect(),
            at: list.iter().position(|(id, _)| id == chosen).map_or(0, |n| n + 1),
        };
        let picks = vec![pick("Goal", "all goals", &goals, &now.goal), pick("Board", "all boards", &boards, &now.board)];
        let ids = |list: Vec<(String, String)>| list.into_iter().map(|(id, _)| id).collect();
        let what = What::Filter { finished, goals: ids(goals), boards: ids(boards) };
        let title = if finished { "Filter the finished work" } else { "Filter the queue" };
        let text = if finished { "It only changes what you see. The button for many results then acts on what you see." } else { "It only changes what you see. The buttons for many todos then act on what you see." };
        let hint = if finished { "In the title or the number" } else { "In the title, the number or the reason" };
        Form { picks, ..Form::new(what, title, text, vec![entry("Words", hint, &now.words)], "Show them") }
    }

    fn picked(&self, i: usize) -> usize {
        self.picks.get(i).map_or(0, |pick| pick.at)
    }

    fn value(&self, i: usize) -> String {
        self.fields.get(i).map(|f| f.input.text.clone()).unwrap_or_default()
    }

    /// The field that a dropped picture goes to.
    fn picture(&mut self) -> Option<&mut TextInput> {
        matches!(self.what, What::Note(_) | What::Feedback(_)).then_some(())?;
        self.fields.get_mut(1).map(|f| &mut f.input)
    }
}

/// The approval of what a `factory.yaml` may run.
#[derive(Clone, Debug, PartialEq)]
pub struct Connect {
    pub group: String,
    pub top: usize,
    /// The last line was on the screen, for this fingerprint.
    pub read: String,
    pub sel: usize,
}

/// A file of a group that waits for its approval.
pub(crate) fn unconnected<'a>(app: &'a App, group: &str) -> Option<&'a Unconnected> {
    app.works.page.as_ref()?.unconnected.iter().find(|u| u.group == group)
}

/// The factory that a group has already.
fn factory_of(app: &App, group: &str) -> Option<String> {
    app.works.page.as_ref()?.factories.iter().find(|f| f.group == group && f.source != canvas_model::works::PageSource::Group).map(|f| f.id.clone())
}

/// All of what is approved: nothing in it is cut.
fn connect_lines(file: &Unconnected, width: usize) -> Vec<(String, Style)> {
    let mut lines: Vec<(String, Style)> = Vec::new();
    let mut say = |text: &str, style: Style| lines.extend(wrap(&clean_all(text), width).into_iter().map(|l| (l, style)));
    say(&file.path, fg(GRAY));
    say("After your approval, the factory may run and change exactly this:", fg(TEXT));
    for part in &file.parts {
        say(&format!("• {part}"), bold(TEXT));
    }
    if file.parts.is_empty() {
        say("? The file does not say what it runs.", bold(ATTENTION));
    }
    if !file.difference.is_empty() {
        say("Changed since your last approval:", bold(ATTENTION));
        for line in &file.difference {
            say(line, fg(TEXT));
        }
    }
    for finding in &file.findings {
        let place = if finding.line == 0 { String::new() } else { format!("line {}: ", finding.line) };
        say(&format!("! {place}{}", finding.text), bold(ATTENTION));
    }
    say("End of the list.", fg(MUTED));
    lines
}

/// A person approved the whole list: `None` while the end was not on screen.
fn approve(app: &mut App, dialog: &Connect) -> Outcome {
    let Some(file) = unconnected(app, &dialog.group) else { return Outcome::Close };
    if file.fingerprint.is_empty() {
        app.notify("Atelier has not checked this file yet: there is nothing to approve.", false);
        return Outcome::Keep;
    }
    if dialog.read != file.fingerprint {
        app.notify("Read the list to its end first.", false);
        return Outcome::Keep;
    }
    let op = match factory_of(app, &dialog.group) {
        // It is connected already, whatever changed in its file.
        Some(factory) => Op::Approve { factory, fingerprint: file.fingerprint.clone() },
        None => Op::Connect { group: dialog.group.clone(), fingerprint: file.fingerprint.clone() },
    };
    if data::send(app, op) { Outcome::Close } else { Outcome::Keep }
}

/// Sends what a form says; the error stays in the form.
fn submit(app: &mut App, form: &mut Form) -> Outcome {
    if form.upload.is_some() { return Outcome::Keep; }
    let Some(page) = app.works.factory(&form.factory) else {
        app.notify("That factory is not on this canvas any more. Nothing was sent.", true);
        return Outcome::Close;
    };
    let factory = page.id.clone();
    let group = page.group.clone();
    let first = form.value(0);
    let words = !matches!(form.what, What::FeedbackSearch | What::Feedback(_) | What::Round | What::NeedNote(_) | What::Budget(_) | What::Claim(_) | What::Hold(_) | What::Filter { .. });
    if first.trim().is_empty() && words {
        form.focus = 0;
        form.error = Some(
            match form.what {
                What::NotRight(_) => "Say what is not right.",
                What::Note(_) => "Write what you see.",
                What::Goal => "Write the goal.",
                What::TakeOver => "Which file?",
                _ => "Write something first.",
            }
            .into(),
        );
        return Outcome::Keep;
    }
    if form.what == What::TakeOver {
        return match handover(&factory, &first, data::now(app)) {
            Ok(confirm) => {
                super::confirm(app, confirm);
                Outcome::Close
            }
            Err(why) => {
                form.error = Some(why);
                Outcome::Keep
            }
        };
    }
    let now = data::now(app);
    let sent = match &form.what {
        What::FeedbackSearch => {
            app.works.feedback_search = first.trim().to_lowercase();
            super::feedback::reset(app);
            true
        }
        What::Feedback(post) => {
            if !page.feedback_enabled || data::condition(app) != data::Condition::Shown {
                form.error = Some("Not connected to this factory. Your draft is here.".into());
                return Outcome::Keep;
            }
            let reaction = match form.picked(0) { 1 => Reaction::Useful, 2 => Reaction::NotUseful, _ => Reaction::Comment };
            let attachment = form.value(1).trim().to_owned();
            if reaction == Reaction::Comment && first.trim().is_empty() && attachment.is_empty() {
                form.error = Some("Write a comment, attach a file or choose a reaction.".into());
                return Outcome::Keep;
            }
            let mut post = post.clone();
            let (Submission::Start { note, .. } | Submission::Reply { note, .. }) = &mut *post;
            *note = Note { reaction, text: first, attachment };
            data::send(app, Op::Feedback { factory, post })
        }
        What::TakeOver => false,
        What::Budget(agent) => {
            let (mode, end) = (MODES[form.picked(0).min(MODES.len() - 1)].0, form.picked(1));
            // Normal has no end: nothing comes after it.
            let ends = mode != BudgetMode::Normal;
            let act = ControlAct::Budget { agent: agent.clone(), mode, until_ms: until(now, end).filter(|_| ends), until_reset: ends && end == TIMES.len(), cap: None };
            data::send(app, Op::Control { factory, act })
        }
        What::Claim(resource) => {
            let until_ms = until(now, form.picked(0)).unwrap_or(now);
            data::send(app, Op::Control { factory, act: ControlAct::Claim { resource: resource.clone(), until_ms } })
        }
        What::Hold(ids) => super::queue::send(app, &factory, ids, &QueueAct::Hold { why: first.trim().to_owned(), until_ms: until(now, form.picked(0)) }),
        What::Filter { finished, goals, boards } => {
            let id = |list: &[String], at: usize| at.checked_sub(1).and_then(|at| list.get(at)).cloned().unwrap_or_default();
            let filter = super::queue::Filter { goal: id(goals, form.picked(0)), board: id(boards, form.picked(1)), words: first.trim().to_owned() };
            if *finished {
                super::filter_finished(app, filter);
            } else {
                app.works.queue = filter;
                app.works.scroll.remove(&super::Screen::Queue);
            }
            true
        }
        What::NeedNote(need) => {
            if first.trim().is_empty() {
                app.works.notes.remove(&of(&factory, need));
            } else {
                app.works.notes.insert(of(&factory, need), first);
            }
            true
        }
        What::NotRight(todo) => data::send_todo(app, &factory, todo, TodoOp::Verdict { id: todo.clone(), verdict: VerdictKind::NotRight, comment: Some(first), rev: form.rev }),
        What::AskBack(need) => data::send(app, Op::AskBack { factory, need: need.clone(), text: first }),
        What::LoopFeedback(id) => data::send(app, Op::LoopFeedback { factory, id: id.clone(), text: first }),
        What::Note(round) => {
            let build = form.value(2);
            app.works.builds.insert(of(&factory, round), build.clone());
            data::send(app, Op::RoundNote { factory, round: round.clone(), words: first, picture: form.value(1), build })
        }
        What::Round => data::send(app, Op::RoundStart { factory, title: first, build: form.value(1) }),
        What::Goal => {
            let Some(board) = crate::tasks::book(app).and_then(|b| b.boards_of_group(&group).first().map(|b| b.id.clone())) else {
                form.error = Some("This group has no todo board yet: link one on the canvas (☑ +).".into());
                return Outcome::Keep;
            };
            let done_when: Vec<String> = (1..form.fields.len()).map(|i| form.value(i).trim().to_owned()).filter(|l| !l.is_empty()).collect();
            let goal = NewTodo { board, title: first.trim().to_owned(), level: Some(Level::Goal), done_when, ..NewTodo::default() };
            data::send_todo(app, &factory, "new goal", TodoOp::Add(Box::new(goal)))
        }
    };
    if sent {
        Outcome::Close
    } else {
        // The words stay: nothing is sent later by itself.
        form.error = Some("Not sent. Your words stay here.".into());
        Outcome::Keep
    }
}

const MAX_HANDOVER: u64 = 4 << 20;

/// Reads a handover file and says what is in it: only then a person can take
/// it over, and exactly what was read goes out.
fn handover(factory: &str, path: &str, now: u64) -> Result<Confirm, String> {
    let path = std::path::Path::new(path.trim().trim_matches('"'));
    let meta = std::fs::metadata(path).map_err(|e| format!("This file cannot be read: {e}"))?;
    if !meta.is_file() || meta.len() > MAX_HANDOVER {
        return Err("This is not a handover file.".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("This file cannot be read: {e}"))?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "This is not a handover file: it is not JSON.")?;
    let (from, of) = (value["from"].as_str().unwrap_or_default(), value["factory"].as_str().unwrap_or_default());
    if value["format"].as_u64().is_none() || of.is_empty() {
        return Err("This is not a handover file: it names no factory.".into());
    }
    let count = |name: &str| value[name].as_array().map_or(0, Vec::len);
    let made = match value["at_ms"].as_u64().filter(|at| *at > 0) {
        Some(at) => format!("Made: {} ago", crate::paths::format_age(at, now)),
        None => "Made: not known".into(),
    };
    let lines = vec![
        path.display().to_string(),
        format!("Factory in the file: {of}"),
        format!("From: {}", if from.is_empty() { "not known" } else { from }),
        made,
        format!("Pieces of work: {} · loops: {}", count("items"), count("loops")),
        String::new(),
        "This factory takes them over and is paused. It starts nothing until you resume it.".into(),
    ];
    Ok(Confirm::new("Take this over?", lines, "Take over", Action::Send(Op::TakeOver { factory: factory.to_owned(), handover: value })))
}

/// A request that the service refused or did not answer: its words come
/// back, with the reason.
pub(super) fn give_back(app: &mut App, pending: &super::send::Pending, why: &str) {
    use super::send::What as Sent;
    let mut form = match &pending.what {
        Sent::Works(Op::Feedback { post, .. }) => Form::feedback(post.clone()),
        Sent::Works(Op::AskBack { need, text, .. }) => with(Form::ask_back(need, ""), &[text]),
        Sent::Works(Op::LoopFeedback { id, text, .. }) => with(Form::loop_feedback(id, ""), &[text]),
        Sent::Works(Op::RoundNote { round, words, picture, build, .. }) => with(Form::note(round, build), &[words, picture]),
        Sent::Works(Op::RoundStart { title, build, .. }) => with(Form::round("a round"), &[title, build]),
        Sent::Todo(TodoOp::Verdict { id, comment: Some(comment), .. }, _) => with(Form::not_right(id, ""), &[comment]),
        Sent::Todo(TodoOp::Add(goal), _) => with(Form::goal(), &std::iter::once(&goal.title).chain(&goal.done_when).collect::<Vec<_>>()),
        // An answer, a verdict without words: the notice says it.
        _ => return,
    };
    form.factory = pending.factory.clone();
    if let Some(page) = app.works.factory(&form.factory) { form.describe_reply(page); }
    if let What::NotRight(todo) = &form.what {
        // The person reads the todo of now before the words go out again.
        form.rev = app.works.factory(&form.factory).and_then(|page| super::rev_of(page, todo));
    }
    form.error = Some(if why.is_empty() { "The service refused it.".into() } else { why.to_owned() });
    app.works.kept.push(form);
    show_kept(app);
}

/// Words that came back show when nothing else is open: never on top of
/// something the person does now, and never lost.
pub(super) fn show_kept(app: &mut App) {
    if !app.modals.is_empty() {
        return;
    }
    if !app.works.said.is_empty() {
        let (ok, text) = app.works.said.remove(0);
        super::info(app, if ok { "Done" } else { "Not done" }, text.lines().map(str::to_owned).collect());
        app.needs_draw = true;
        return;
    }
    if app.works.kept.is_empty() {
        return;
    }
    if let Some(at) = app.works.kept.iter().position(|f| app.works.factory(&f.factory).is_some()) {
        let form = app.works.kept.remove(at);
        super::form(app, form);
        app.needs_draw = true;
    }
}

fn with(mut form: Form, values: &[&String]) -> Form {
    for (field, value) in form.fields.iter_mut().zip(values) {
        field.input.set(value);
    }
    form
}

pub(crate) fn start_upload(app: &mut App) -> Option<uuid::Uuid> {
    let Modal::Works(dialog) = app.modals.last_mut()? else { return None };
    let Dialog::Form(form) = &mut **dialog else { return None };
    form.picture()?;
    let ticket = uuid::Uuid::new_v4();
    form.upload = Some(ticket);
    app.needs_draw = true;
    Some(ticket)
}

pub(crate) fn finish_upload(app: &mut App, ticket: uuid::Uuid, result: anyhow::Result<String>) {
    for modal in &mut app.modals {
        if let Modal::Works(dialog) = modal && let Dialog::Form(form) = &mut **dialog && form.upload == Some(ticket) {
            form.upload = None;
            form.error = match result {
                Ok(path) => { form.fields[1].input.set(&path); None }
                Err(e) => Some(format!("Attachment failed: {e:#}")),
            };
            app.needs_draw = true;
            return;
        }
    }
}

/// A round note or feedback form accepts a dropped file.
pub fn wants_picture(app: &App) -> bool {
    matches!(app.modals.last(), Some(Modal::Works(dialog)) if matches!(&**dialog, Dialog::Form(form) if matches!(form.what, What::Note(_) | What::Feedback(_))))
}

/// Files dropped while a note is written: the first one is its picture.
/// False: there is no such dialog.
pub fn drop_picture(app: &mut App, path: &str) -> bool {
    if let Some(Modal::Works(dialog)) = app.modals.last_mut()
        && let Dialog::Form(form) = &mut **dialog
        && let Some(input) = form.picture()
    {
        input.set(path);
        form.focus = 1;
        app.needs_draw = true;
        return true;
    }
    false
}

pub(super) fn draw(app: &mut App, buf: &mut Buffer, screen: Rect, dialog: &Dialog, ctx: &mut Ctx) -> (Rect, Option<(u16, u16)>) {
    let width = 78u16.min(screen.width.saturating_sub(4));
    let room = width as usize - 6;
    let mut cursor = None;
    let base = |style: Style| style.bg(MODAL);
    match dialog {
        Dialog::Info { title, lines, top } => {
            let text: Vec<String> = lines.iter().flat_map(|l| wrap(&clean_all(l), room)).collect();
            let rect = centered(screen, width, text.len().min(500) as u16 + 6);
            panel(buf, rect, &clean(title));
            let shown = rect.height.saturating_sub(5) as usize;
            let top = (*top).min(text.len().saturating_sub(shown));
            for (i, line) in text.iter().skip(top).take(shown).enumerate() {
                put(buf, rect.x as i32 + 3, rect.y as i32 + 2 + i as i32, line, base(fg(TEXT)), rect);
            }
            let y = rect.bottom() as i32 - 2;
            let end = button(buf, ctx, rect.x as i32 + 3, y, "OK", true, true, 0, rect);
            if text.len() > shown {
                put(buf, end, y, &format!("↑ ↓ {} of {} lines", top + shown, text.len()), base(fg(MUTED)), rect);
            }
            (rect, None)
        }
        Dialog::Confirm(confirm) => {
            let text: Vec<String> = confirm.lines.iter().flat_map(|l| wrap(&clean_all(l), room)).collect();
            let picks = confirm.picks.len() as u16 * 2;
            let rect = centered(screen, width, text.len().min(500) as u16 + 6 + picks);
            panel(buf, rect, &clean(&confirm.title));
            let shown = rect.height.saturating_sub(5 + picks) as usize;
            let top = confirm.top.min(text.len().saturating_sub(shown));
            let end = top + shown >= text.len();
            app.works.confirm_seen |= end;
            for (i, line) in text.iter().skip(top).take(shown).enumerate() {
                put(buf, rect.x as i32 + 3, rect.y as i32 + 2 + i as i32, line, base(fg(TEXT)), rect);
            }
            for (i, pick) in confirm.picks.iter().enumerate() {
                draw_pick(buf, ctx, rect, rect.bottom() as i32 - 2 - picks as i32 + 2 * i as i32, pick, i, confirm.sel == 2 + i);
            }
            let y = rect.bottom() as i32 - 2;
            let x = button(buf, ctx, rect.x as i32 + 3, y, &confirm.yes, confirm.sel == 0, false, 0, rect);
            let x = button(buf, ctx, x, y, "Cancel", confirm.sel == 1, true, 1, rect);
            if !end {
                put(buf, x, y, &format!("↓ {} more lines", text.len() - top - shown), base(fg(ATTENTION)), rect);
            }
            (rect, None)
        }
        Dialog::Form(form) => {
            let text: Vec<String> = wrap(&clean(&form.text), room).into_iter().take(3).collect();
            let rect = centered(screen, width, (text.len() + (form.fields.len() + form.picks.len()) * 2 + 7) as u16);
            panel(buf, rect, &clean(&form.title));
            let mut y = rect.y as i32 + 2;
            for line in &text {
                put(buf, rect.x as i32 + 3, y, line, base(fg(GRAY)), rect);
                y += 1;
            }
            y += 1;
            for (i, f) in form.fields.iter().enumerate() {
                put(buf, rect.x as i32 + 3, y, f.label, base(fg(GRAY)), rect);
                let at = field(buf, rect.x as i32 + 18, y, rect.width as i32 - 21, &f.input, form.focus == i, f.hint, rect);
                cursor = cursor.or(at);
                ctx.hit(Rect::new(rect.x + 3, y as u16, rect.width - 6, 1), AppHit::ListRow(i));
                y += 2;
            }
            for (i, pick) in form.picks.iter().enumerate() {
                let i = form.fields.len() + i;
                if matches!(form.what, What::Feedback(_)) && rect.width >= 63 {
                    put(buf, rect.x as i32 + 3, y, "Reaction", base(fg(GRAY)), rect);
                    let mut x = rect.x as i32 + 18;
                    for (at, label) in pick.options.iter().enumerate() {
                        x = button(buf, ctx, x, y, label, pick.at == at, form.focus == i, 2 + at, rect);
                    }
                } else { draw_pick(buf, ctx, rect, y, pick, i, form.focus == i); }
                y += 2;
            }
            if form.upload.is_some() {
                put(buf, rect.x as i32 + 3, y, "Attaching… Send when ready.", base(fg(ATTENTION)), rect);
            } else if let Some(error) = &form.error {
                put(buf, rect.x as i32 + 3, y, &truncate(&format!("! {error}"), room), base(bold(ATTENTION)), rect);
            }
            let y = rect.bottom() as i32 - 2;
            let n = form.fields.len() + form.picks.len();
            let x = button(buf, ctx, rect.x as i32 + 3, y, form.yes, form.focus == n, true, 0, rect);
            button(buf, ctx, x, y, "Cancel", form.focus == n + 1, false, 1, rect);
            (rect, cursor)
        }
        Dialog::Connect(connect) => {
            let Some(file) = unconnected(app, &connect.group).cloned() else {
                let rect = centered(screen, width, 7);
                panel(buf, rect, "Factory file");
                put(buf, rect.x as i32 + 3, rect.y as i32 + 2, "This file no longer waits for you.", base(fg(TEXT)), rect);
                button(buf, ctx, rect.x as i32 + 3, rect.bottom() as i32 - 2, "Close", true, true, 1, rect);
                return (rect, None);
            };
            let lines = connect_lines(&file, room);
            let rect = centered(screen, width, lines.len().min(500) as u16 + 6);
            panel(buf, rect, &format!("Connect {}?", clean(&file.name)));
            let shown = rect.height.saturating_sub(5) as usize;
            let top = connect.top.min(lines.len().saturating_sub(shown));
            for (i, (line, style)) in lines.iter().skip(top).take(shown).enumerate() {
                put(buf, rect.x as i32 + 3, rect.y as i32 + 2 + i as i32, line, base(*style), rect);
            }
            let y = rect.bottom() as i32 - 2;
            let end = top + shown >= lines.len();
            let read = end || connect.read == file.fingerprint;
            let label = if file.fingerprint.is_empty() { "Approve (not checked yet)" } else if read { "Approve" } else { "Approve (read to the end first)" };
            let x = button(buf, ctx, rect.x as i32 + 3, y, label, connect.sel == 0, false, 0, rect);
            let x = button(buf, ctx, x, y, "Not now", connect.sel == 1, true, 1, rect);
            if !end {
                put(buf, x, y, &format!("↓ {} more lines", lines.len() - top - shown), base(fg(ATTENTION)), rect);
            }
            // The dialog drawn is a copy: what was on screen is noted beside it.
            app.works.connect_seen = Some((file.fingerprint.clone(), end, lines.len().saturating_sub(shown)));
            (rect, None)
        }
    }
}

/// A choice on one line; `row`: its number for a click.
fn draw_pick(buf: &mut Buffer, ctx: &mut Ctx, rect: Rect, y: i32, pick: &Pick, row: usize, on: bool) {
    put(buf, rect.x as i32 + 3, y, pick.label, fg(GRAY).bg(MODAL), rect);
    let words = pick.options.get(pick.at).map(String::as_str).unwrap_or_default();
    let text = format!("◂ {} ▸", truncate(words, (rect.width as usize).saturating_sub(25)));
    let style = if on { bold(TEXT).bg(PANEL_HI).add_modifier(Modifier::UNDERLINED) } else { fg(TEXT).bg(PANEL_HI) };
    let end = put(buf, rect.x as i32 + 18, y, &text, style, rect);
    if pick.options.len() > 2 {
        put(buf, end + 1, y, &format!("{} of {}", pick.at + 1, pick.options.len()), fg(MUTED).bg(MODAL), rect);
    }
    // The left arrow goes back, all the rest goes on.
    ctx.hit(Rect::new(rect.x + 3, y as u16, rect.width - 6, 1), AppHit::ListRow(row));
    ctx.hit(Rect::new(rect.x + 18, y as u16, 2, 1), AppHit::ListRow(BACK + row));
}

/// Takes over what the last drawing of the approval showed.
fn seen(app: &App, connect: &mut Connect) {
    if let Some((fingerprint, end, last)) = &app.works.connect_seen {
        connect.top = connect.top.min(*last);
        if *end {
            connect.read = fingerprint.clone();
        }
    }
}

/// The person said yes: for the factory that the question was about, once
/// all of the question was on the screen.
fn yes(app: &mut App, confirm: &Confirm) -> Outcome {
    if !app.works.confirm_seen {
        app.notify("Read it to its end first.", false);
        return Outcome::Keep;
    }
    if data::current(app).map(|f| f.id.as_str()) != Some(confirm.factory.as_str()) {
        app.notify("The page shows another factory now. Nothing was sent.", true);
        return Outcome::Close;
    }
    let action = confirm.chosen();
    app.needs_draw = true;
    Outcome::CloseAndRun(crate::dialogs::Action::Works(action))
}

pub(super) fn key(app: &mut App, dialog: &mut Dialog, key: KeyEvent) -> Outcome {
    if key.code == KeyCode::Esc {
        return Outcome::Close;
    }
    match dialog {
        Dialog::Info { top, .. } => match key.code {
            KeyCode::Enter => return Outcome::Close,
            KeyCode::Up => *top = top.saturating_sub(1),
            KeyCode::Down => *top += 1,
            KeyCode::PageUp => *top = top.saturating_sub(10),
            KeyCode::PageDown => *top += 10,
            _ => {}
        },
        Dialog::Confirm(confirm) => match key.code {
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if confirm.sel > 1 => {
                if let Some(pick) = confirm.picks.get_mut(confirm.sel - 2) {
                    pick.turn(if key.code == KeyCode::Left { -1 } else { 1 });
                }
            }
            KeyCode::Tab | KeyCode::BackTab => confirm.step(key.code == KeyCode::BackTab),
            KeyCode::Left | KeyCode::Right => confirm.sel = 1 - confirm.sel,
            KeyCode::Up => confirm.top = confirm.top.saturating_sub(1),
            KeyCode::Down => confirm.top += 1,
            KeyCode::Enter if confirm.sel > 1 => confirm.step(false),
            KeyCode::Enter if confirm.sel == 0 => return yes(app, confirm),
            KeyCode::Enter => return Outcome::Close,
            _ => {}
        },
        Dialog::Form(form) => {
            let n = form.fields.len() + form.picks.len();
            let pick = form.focus.checked_sub(form.fields.len()).filter(|i| *i < form.picks.len());
            match key.code {
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if pick.is_some() => {
                    if let Some(pick) = pick.and_then(|i| form.picks.get_mut(i)) {
                        pick.turn(if key.code == KeyCode::Left { -1 } else { 1 });
                    }
                }
                KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1) % (n + 2),
                KeyCode::BackTab | KeyCode::Up => form.focus = (form.focus + n + 1) % (n + 2),
                KeyCode::Enter if form.focus == n + 1 => return Outcome::Close,
                KeyCode::Enter => return submit(app, form),
                _ => {
                    if let Some(f) = form.fields.get_mut(form.focus) {
                        f.input.handle(&key);
                        form.error = None;
                    }
                }
            }
        }
        Dialog::Connect(connect) => {
            seen(app, connect);
            match key.code {
                KeyCode::Up => connect.top = connect.top.saturating_sub(1),
                KeyCode::Down => connect.top += 1,
                KeyCode::PageUp => connect.top = connect.top.saturating_sub(10),
                KeyCode::PageDown => connect.top += 10,
                KeyCode::End => connect.top = usize::MAX / 2,
                KeyCode::Home => connect.top = 0,
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => connect.sel = 1 - connect.sel,
                KeyCode::Enter if connect.sel == 0 => return approve(app, connect),
                KeyCode::Enter => return Outcome::Close,
                _ => {}
            }
        }
    }
    Outcome::Keep
}

pub(super) fn mouse(app: &mut App, dialog: &mut Dialog, mouse: MouseEvent, hit: Option<AppHit>) -> Outcome {
    let wheel: isize = match mouse.kind {
        MouseEventKind::ScrollUp => -3,
        MouseEventKind::ScrollDown => 3,
        _ => 0,
    };
    let pressed = if mouse.kind == MouseEventKind::Down(MouseButton::Left) { hit } else { None };
    match dialog {
        Dialog::Info { top, .. } => {
            *top = top.saturating_add_signed(wheel);
            if pressed == Some(AppHit::Button(0)) {
                return Outcome::Close;
            }
        }
        Dialog::Confirm(confirm) => {
            confirm.top = confirm.top.saturating_add_signed(wheel);
            match pressed {
                Some(AppHit::Button(0)) => return yes(app, confirm),
                Some(AppHit::Button(_)) => return Outcome::Close,
                Some(AppHit::ListRow(i)) => {
                    let (at, by) = if i >= BACK { (i - BACK, -1) } else { (i, 1) };
                    if let Some(pick) = confirm.picks.get_mut(at) {
                        pick.turn(by);
                        confirm.sel = 2 + at;
                    }
                }
                _ => {}
            }
        }
        Dialog::Form(form) => match pressed {
            Some(AppHit::Button(i @ 2..=4)) if matches!(form.what, What::Feedback(_)) => {
                form.picks[0].at = i - 2;
                form.focus = 0;
                form.error = None;
            }
            Some(AppHit::Button(0)) => return submit(app, form),
            Some(AppHit::Button(_)) => return Outcome::Close,
            Some(AppHit::ListRow(i)) => {
                let (at, by) = if i >= BACK { (i - BACK, -1) } else { (i, 1) };
                form.focus = at;
                if let Some(pick) = at.checked_sub(form.fields.len()).and_then(|i| form.picks.get_mut(i)) {
                    pick.turn(by);
                }
            }
            _ => {}
        },
        Dialog::Connect(connect) => {
            seen(app, connect);
            connect.top = connect.top.saturating_add_signed(wheel);
            match pressed {
                Some(AppHit::Button(0)) => return approve(app, connect),
                Some(AppHit::Button(_)) => return Outcome::Close,
                _ => {}
            }
        }
    }
    Outcome::Keep
}

pub(super) fn text(_app: &mut App, dialog: &mut Dialog, text: &str) {
    if let Dialog::Form(form) = dialog
        && let Some(f) = form.fields.get_mut(form.focus)
    {
        f.input.insert(text);
        form.error = None;
    }
}

/// Texts by id (notes for answers, the build of a round's last note).
pub(crate) type Texts = BTreeMap<String, String>;

/// The key of a text for a question or a round: each factory counts its own.
pub(crate) fn of(factory: &str, id: &str) -> String {
    format!("{factory}\n{id}")
}
