//! The Tasks space's dialogs: one-line prompts ([`Prompt`] for an [`Ask`]),
//! a new todo ([`NewTodoForm`]), checkboxes ([`Checks`]: the boards of a
//! group, the groups of a board, the labels of an old book), one of a list
//! ([`Picker`]), a new source ([`ConnectForm`]), a ticket's new text
//! ([`NewText`]), a todo's body in the editor
//! and a quick look at a card. Pickers, menus and confirmations use the app's own.

use canvas_model::todos::{Level, NewTodo, Priority, Status, TodoBook, TodoOp, TodoType, TodoUpdate, VerdictKind};
use canvas_model::works::sources::SourceOp;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use super::book::{self, book, type_color, type_glyph};
use super::{Action, Dialog, TicketText, chat, flows, sources, views};
use crate::app::App;
use crate::dialogs::{Hit as AppHit, TextInput};
use crate::input::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use crate::modals::Outcome;
use crate::paint::{ACCENT, GRAY, MODAL, MUTED, NEGATIVE, PANEL_HI, SELECT, TEXT, bold, fg, fill, put, text_width, truncate};
use crate::ui_modals::{Ctx, button, centered, field, panel};

/// What a prompt asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    RenameTodo(String),
    /// Why a todo is blocked (empty: not blocked any more).
    Blocked(String),
    AddCheck(String),
    /// A note for a todo's log.
    Note(String),
    /// Declines a proposal with a reason.
    Decline(String),
    /// What is not right with a result (it is needed: it goes back to work with it).
    NotRight(String, u64),
    /// A line of a goal's "done when".
    AddDone(String),
    /// How you can try the result.
    TryIt(String),
    /// A board linked to a group, or a swimlane of a board.
    NewBoard { group: Option<String>, parent: Option<String> },
    RenameBoard(String),
    Prefix(String),
    Wip(String),
    /// A board's notes folder.
    Notes(String),
    /// The book's Markdown mirror (`default`: `<notebook root>/Todos/Backlog.md`).
    Mirror { default: Option<String> },
    /// Where to write a board as JSON Canvas.
    Export { board: String, default: Option<String> },
}

#[derive(Clone, Debug)]
pub struct Prompt {
    pub ask: Ask,
    pub title: String,
    pub hint: String,
    pub input: TextInput,
    pub error: Option<String>,
}

impl Prompt {
    /// The prompt for `ask` with the current value (`None`: what it is about is gone).
    pub fn new(app: &App, ask: Ask) -> Option<Prompt> {
        let book = book(app);
        let todo = |id: &str| book.and_then(|b| b.todo(id)).cloned();
        let board = |id: &str| book.and_then(|b| b.board(id)).cloned();
        let (title, hint, text) = match &ask {
            Ask::RenameTodo(id) => (format!("Rename {id}"), "Its title.".to_owned(), todo(id)?.title),
            Ask::Blocked(id) => (format!("Why is {id} blocked?"), "Empty: not blocked any more.".into(), todo(id)?.blocked.unwrap_or_default()),
            Ask::AddCheck(id) => (format!("Checklist item for {id}"), "Something to tick off.".into(), String::new()),
            Ask::Note(id) => (format!("Note on {id}"), "Added to its log.".into(), String::new()),
            Ask::Decline(id) => (format!("Decline {id}"), "Why (optional): kept in its log.".into(), String::new()),
            Ask::NotRight(id, _) => (format!("What is not right with {id}?"), "In your words: it goes back to work with them.".into(), String::new()),
            Ask::AddDone(id) => (format!("{id} is done when…"), "One line that can be proven.".into(), String::new()),
            Ask::TryIt(id) => (format!("How to try {id}"), "One line; empty: none.".into(), todo(id)?.try_it.unwrap_or_default()),
            Ask::NewBoard { group, parent } => {
                let group_name = group.as_deref().and_then(|g| app.doc.group(g)).map(|g| g.name.clone());
                match (parent.as_deref().and_then(board), group_name) {
                    (Some(parent), _) => (format!("New swimlane of “{}”", parent.name), "Its name; it shares the board's columns and prefix.".into(), String::new()),
                    (None, Some(name)) => ("New todo board".into(), format!("Its name; linked to the group “{name}”."), name),
                    (None, None) => ("New todo board".into(), "Its name; the id prefix comes from it (Decomps: DEC).".into(), String::new()),
                }
            }
            Ask::RenameBoard(id) => ("Rename board".into(), "Its name.".into(), board(id)?.name),
            Ask::Prefix(id) => {
                let b = board(id)?;
                (format!("Prefix of “{}”", b.name), "2 to 5 letters A-Z; existing todos keep their ids.".into(), b.prefix)
            }
            Ask::Wip(id) => {
                let b = board(id)?;
                (format!("WIP limit of “{}”", b.name), "Todos in progress at most (a warning, not a rule); 0: none.".into(), b.wip.map(|w| w.to_string()).unwrap_or_default())
            }
            Ask::Notes(id) => {
                let b = board(id)?;
                (format!("Notes folder of “{}”", b.name), "A folder on the service's machine; empty: none.".into(), b.notes.unwrap_or_default())
            }
            Ask::Mirror { default } => {
                let current = book.and_then(|b| b.settings.mirror.clone());
                ("Markdown mirror of the todos".into(), "Rewritten by the service after every change; empty: no mirror.".into(), current.or(default.clone()).unwrap_or_default())
            }
            Ask::Export { board: id, default } => (format!("Export “{}” as JSON Canvas", board(id)?.name), "A .canvas file inside the notebook's folders (replaced if there).".into(), default.clone().unwrap_or_default()),
        };
        Some(Prompt { ask, title, hint, input: TextInput::new(&text), error: None })
    }
}

/// Applies a prompt's answer; `Err`: why not (the prompt stays open).
pub fn submit(app: &mut App, ask: &Ask, text: &str) -> Result<(), String> {
    let text = text.trim().to_owned();
    let needed = |what: &str| if text.is_empty() { Err(format!("Type {what} first.")) } else { Ok(()) };
    let update = |id: &str| TodoUpdate { id: id.to_owned(), ..Default::default() };
    let board_op = |board: &str, name: Option<String>, prefix: Option<String>, wip: Option<u32>, notes: Option<String>| TodoOp::UpdateBoard { board: board.to_owned(), name, prefix, wip, color: None, notes, policy: None, statuses: None };
    let op = match ask {
        Ask::RenameTodo(id) => {
            needed("a title")?;
            TodoOp::Update(Box::new(TodoUpdate { title: Some(text), ..update(id) }))
        }
        Ask::Blocked(id) => TodoOp::Update(Box::new(TodoUpdate { blocked: Some(text), ..update(id) })),
        Ask::AddCheck(id) => {
            needed("the item")?;
            TodoOp::AddCheck { id: id.clone(), text }
        }
        Ask::Note(id) => {
            needed("the note")?;
            TodoOp::Note { id: id.clone(), text }
        }
        Ask::Decline(id) => TodoOp::Decline { id: id.clone(), reason: Some(text).filter(|t| !t.is_empty()) },
        Ask::NotRight(id, rev) => {
            needed("what is not right")?;
            TodoOp::Verdict { id: id.clone(), verdict: VerdictKind::NotRight, comment: Some(text), rev: Some(*rev) }
        }
        Ask::AddDone(id) => {
            needed("the line")?;
            let mut lines: Vec<String> = book(app).and_then(|b| b.todo(id)).map(|t| t.done_when.iter().map(|l| l.text.clone()).collect()).unwrap_or_default();
            lines.push(text);
            TodoOp::Update(Box::new(TodoUpdate { done_when: Some(lines), ..update(id) }))
        }
        Ask::TryIt(id) => TodoOp::Update(Box::new(TodoUpdate { try_it: Some(text), ..update(id) })),
        Ask::NewBoard { group, parent } => {
            needed("a name")?;
            TodoOp::AddBoard { name: text, prefix: None, parent: parent.clone(), groups: group.iter().cloned().collect(), x: None, y: None }
        }
        Ask::RenameBoard(id) => {
            needed("a name")?;
            board_op(id, Some(text), None, None, None)
        }
        Ask::Prefix(id) => {
            needed("a prefix")?;
            board_op(id, None, Some(text.to_ascii_uppercase()), None, None)
        }
        Ask::Wip(id) => {
            let wip = if text.is_empty() { 0 } else { text.parse::<u32>().map_err(|_| "A number of todos, like 3 (0: no limit).".to_owned())? };
            board_op(id, None, None, Some(wip), None)
        }
        Ask::Notes(id) => board_op(id, None, None, None, Some(text)),
        Ask::Mirror { .. } => TodoOp::SetMirror { path: Some(text).filter(|t| !t.is_empty()) },
        Ask::Export { board, .. } => {
            needed("a path")?;
            flows::export(app, board, text);
            return Ok(());
        }
    };
    match book::apply(app, op) {
        Some(applied) => {
            match (ask, applied.created) {
                (Ask::NewBoard { .. }, Some(created)) => flows::show_board(app, &created),
                (Ask::Decline(id), _) => flows::left_intake(app, id),
                _ => {}
            }
            Ok(())
        }
        None => Err(app.notice.as_ref().map(|n| n.text.clone()).unwrap_or_else(|| "Refused.".into())),
    }
}

/// The new-todo dialog: a title, a type and a priority, for a lane's column.
#[derive(Clone, Debug)]
pub struct NewTodoForm {
    /// The board or sub-board.
    pub lane: String,
    pub status: Status,
    /// Goal, request or step (`None`: a book from before levels).
    pub level: Option<Level>,
    /// The goal it goes under.
    pub parent: Option<String>,
    pub title: TextInput,
    pub kind: TodoType,
    pub priority: Priority,
    /// 0 title, 1 type, 2 priority, 3 Create, 4 Cancel.
    pub focus: usize,
    pub error: Option<String>,
}

impl NewTodoForm {
    pub fn new(lane: &str, status: Status) -> Self {
        NewTodoForm { lane: lane.to_owned(), status, level: None, parent: None, title: TextInput::default(), kind: TodoType::Feature, priority: Priority::None, focus: 0, error: None }
    }

    /// A step for a lane's column (`levels`: the book has levels).
    pub fn step(lane: &str, status: Status, levels: bool) -> Self {
        NewTodoForm { level: levels.then_some(Level::Step), ..Self::new(lane, status) }
    }

    /// The `Add` operation it makes.
    pub fn op(&self) -> TodoOp {
        TodoOp::Add(Box::new(NewTodo { board: self.lane.clone(), title: self.title.text.trim().to_owned(), kind: self.kind, priority: Some(self.priority), status: Some(self.status), level: self.level, parent: self.parent.clone(), ..Default::default() }))
    }
}

/// What a checkbox dialog links.
#[derive(Clone, Debug, PartialEq)]
pub enum ChecksFor {
    /// The boards linked to a canvas group (id).
    GroupBoards(String),
    /// The canvas groups a board (id) is linked to.
    BoardGroups(String),
    /// The labels that mark a person's asks in a book from before levels.
    Labels,
}

#[derive(Clone, Debug)]
pub struct Checks {
    pub what: ChecksFor,
    pub title: String,
    /// (board or group id, label, linked now, checked here).
    pub items: Vec<(String, String, bool, bool)>,
    /// The highlighted row (after the items: `+ New board for this group`).
    pub sel: usize,
    /// Offers a new board for the group.
    pub new_board: bool,
}

impl Checks {
    /// The boards of the book, checked when linked to `group`.
    pub fn group_boards(app: &App, group: &str) -> Option<Checks> {
        let book = book(app)?;
        let name = app.doc.group(group).map(|g| g.name.clone()).unwrap_or_else(|| group.to_owned());
        let items = book
            .boards
            .iter()
            .map(|b| {
                let label = match b.parent.as_deref().and_then(|p| book.board(p)) {
                    Some(parent) => format!("{} › {}", parent.name, b.name),
                    None => format!("{} · {}", b.name, b.prefix),
                };
                let linked = b.canvas_groups.iter().any(|g| g == group);
                (b.id.clone(), label, linked, linked)
            })
            .collect();
        Some(Checks { what: ChecksFor::GroupBoards(group.to_owned()), title: format!("Todo boards of “{name}”"), items, sel: 0, new_board: true })
    }

    /// The canvas's groups, checked when `board` is linked to them.
    pub fn board_groups(app: &App, board: &str) -> Option<Checks> {
        let b = book(app)?.board(board)?;
        let items = app.doc.groups.iter().filter(|g| !g.is_canvas_agents()).map(|g| (g.id.clone(), g.name.clone(), b.canvas_groups.contains(&g.id), b.canvas_groups.contains(&g.id))).collect();
        Some(Checks { what: ChecksFor::BoardGroups(b.id.clone()), title: format!("Canvas groups of “{}”", b.name), items, sel: 0, new_board: false })
    }

    /// The labels of an old book's open todos (the ones chosen before are ticked).
    pub fn labels(book: &TodoBook) -> Checks {
        let chosen = book.migration.as_ref().map(|m| m.labels.clone()).unwrap_or_default();
        let items = super::intake::labels(book)
            .into_iter()
            .map(|label| {
                let count = book.todos.iter().filter(|t| t.level == Level::Step && t.status.open() && t.labels.contains(&label)).count();
                let on = chosen.contains(&label);
                (label.clone(), format!("{label} ({count})"), on, on)
            })
            .collect();
        Checks { what: ChecksFor::Labels, title: "Which labels mark your asks?".into(), items, sel: 0, new_board: false }
    }

    /// Rows: the items, then the new-board row.
    fn rows(&self) -> usize {
        self.items.len() + usize::from(self.new_board)
    }

    /// The operations for what changed (labels: one, when any is ticked).
    pub fn ops(&self) -> Vec<TodoOp> {
        if self.what == ChecksFor::Labels {
            let labels: Vec<String> = self.items.iter().filter(|i| i.3).map(|i| i.0.clone()).collect();
            return if labels.is_empty() { Vec::new() } else { vec![TodoOp::Candidates { labels }] };
        }
        self.items
            .iter()
            .filter(|(_, _, was, now)| was != now)
            .filter_map(|(id, _, _, now)| match &self.what {
                ChecksFor::GroupBoards(group) => Some(TodoOp::LinkBoard { board: id.clone(), group: group.clone(), unlink: !now }),
                ChecksFor::BoardGroups(board) => Some(TodoOp::LinkBoard { board: board.clone(), group: id.clone(), unlink: !now }),
                ChecksFor::Labels => None,
            })
            .collect()
    }
}

/// One of a list, filtered while you type; choosing runs its action.
#[derive(Clone, Debug)]
pub struct Picker {
    pub title: String,
    pub filter: TextInput,
    /// (label, hint, action).
    pub items: Vec<(String, String, Action)>,
    /// The highlighted one among those that match.
    pub sel: usize,
}

/// Rows a picker shows at most.
const PICKS: usize = 14;

impl Picker {
    pub fn new(title: String, items: Vec<(String, String, Action)>) -> Self {
        Picker { title, filter: TextInput::default(), items, sel: 0 }
    }

    /// The items that match every word typed.
    fn found(&self) -> Vec<&(String, String, Action)> {
        let words: Vec<String> = self.filter.text.to_lowercase().split_whitespace().map(str::to_owned).collect();
        self.items.iter().filter(|(label, _, _)| words.iter().all(|w| label.to_lowercase().contains(w))).collect()
    }

    fn step(&mut self, delta: isize) {
        self.sel = self.sel.saturating_add_signed(delta).min(self.found().len().saturating_sub(1));
    }

    fn choose(&self, row: usize) -> Option<Outcome> {
        self.found().get(row).map(|(_, _, action)| Outcome::CloseAndRun(crate::dialogs::Action::Tasks(action.clone())))
    }
}

/// A new source: its kind, its name, what it reads and the board its
/// requests go to.
#[derive(Clone, Debug)]
pub struct ConnectForm {
    /// Kind, target, name.
    pub fields: [TextInput; 3],
    /// (id, name) of the boards, and the chosen one.
    pub boards: Vec<(String, String)>,
    pub board: usize,
    /// 0 to 2: the fields, 3 the board, 4 Connect, 5 Cancel.
    pub focus: usize,
    pub error: Option<String>,
    /// A chat: it has a name and a board, and nothing that is read.
    pub chat: bool,
}

/// The labels and examples of a connect form's fields.
const CONNECT: [(&str, &str); 3] = [("Kind", "github"), ("Reads", "owner/repository"), ("Name", "shown here; empty: as what it reads")];

impl ConnectForm {
    pub fn new(boards: Vec<(String, String)>, board: usize, chat: bool) -> Self {
        ConnectForm { fields: Default::default(), boards, board, focus: if chat { 2 } else { 0 }, error: None, chat }
    }

    /// The next place with Tab, or the one before.
    fn step(&mut self, back: bool) {
        let first = if self.chat { 2 } else { 0 };
        let n = 6 - first;
        self.focus = first + (self.focus - first + if back { n - 1 } else { 1 }) % n;
    }

    /// The operation it makes; `Err`: what is missing (the field, why).
    pub fn op(&self) -> Result<SourceOp, (usize, String)> {
        let [kind, target, name] = [0, 1, 2].map(|i| self.fields[i].text.trim().to_owned());
        if self.chat {
            if name.is_empty() {
                return Err((2, "Type the name of the chat first.".into()));
            }
            let Some((board, _)) = self.boards.get(self.board) else { return Err((3, "Choose a board first.".into())) };
            return Ok(SourceOp::Connect { kind: "chat".into(), name, target: String::new(), board: board.clone() });
        }
        if kind.is_empty() {
            return Err((0, "Type the kind of source first, for example github.".into()));
        }
        if target.is_empty() {
            return Err((1, "Type what it reads first, for example owner/repository.".into()));
        }
        let Some((board, _)) = self.boards.get(self.board) else { return Err((3, "Choose a board first.".into())) };
        Ok(SourceOp::Connect { kind: kind.to_lowercase(), name: if name.is_empty() { target.clone() } else { name }, target, board: board.clone() })
    }

    fn turn(&mut self, forward: bool) {
        let n = self.boards.len().max(1);
        self.board = if forward { (self.board + 1) % n } else { (self.board + n - 1) % n };
    }
}

/// A ticket's new text beside the one that its request keeps.
#[derive(Clone, Debug)]
pub struct NewText {
    pub source: String,
    pub key: String,
    pub ticket: TicketText,
    /// Use was refused: there is no request to change.
    pub read_only: bool,
    /// The first line that shows.
    pub scroll: usize,
    /// 0 takes the new text, 1 keeps the accepted one, 2 closes.
    pub focus: usize,
}

const NEW_TEXT: [&str; 3] = ["Take the new text", "Keep the accepted text", "Close"];

impl NewText {
    /// *Close* is chosen: nobody takes a text with one key before reading it.
    pub fn new(source: String, key: String) -> Self {
        NewText { source, key, ticket: TicketText::Asked, read_only: false, scroll: 0, focus: 2 }
    }

    /// Scrolls; `end`: the last line that can be the first (`State::text_end`).
    fn turn(&mut self, rows: isize, end: usize) {
        self.scroll = self.scroll.min(end).saturating_add_signed(rows).min(end);
    }

    /// The answer is for the text that shows here: it carries its digest.
    fn press(&self, button: usize) -> Outcome {
        if self.read_only { return Outcome::Close; }
        let TicketText::Got(ticket) = &self.ticket else { return if button == 2 { Outcome::Close } else { Outcome::Keep } };
        let (source, key, words) = (self.source.clone(), self.key.clone(), ticket.words.clone());
        let op = match button {
            0 => SourceOp::TakeText { source, key, words },
            1 => SourceOp::KeepText { source, key, words },
            _ => return Outcome::Close,
        };
        Outcome::CloseAndRun(crate::dialogs::Action::Tasks(Action::Source(op)))
    }

    /// Both texts whole.
    fn lines(&self, app: &App, width: usize) -> Vec<(String, Style)> {
        let ticket = match &self.ticket {
            TicketText::Asked => return vec![("Reading the ticket…".into(), fg(MUTED))],
            TicketText::Failed(why) => return views::whole(&format!("The ticket could not be read: {why}"), width).into_iter().map(|l| (l, fg(NEGATIVE))).collect(),
            TicketText::Got(ticket) => ticket,
        };
        let todo = book(app).and_then(|b| b.todos.iter().find(|t| t.origin.as_ref().is_some_and(|o| o.source == self.source && o.key == self.key)));
        let mut out = Vec::new();
        let mut part = |head: String, title: &str, text: &str| {
            out.push((head, bold(ACCENT)));
            out.extend(views::whole(title, width).into_iter().map(|l| (l, bold(TEXT))));
            out.push((String::new(), fg(TEXT)));
            out.extend(views::whole(if text.trim().is_empty() { "(no text)" } else { text.trim_end() }, width).into_iter().map(|l| (l, fg(TEXT))));
            out.push((String::new(), fg(TEXT)));
        };
        let by = if ticket.author.is_empty() { String::new() } else { format!(" · by {}", ticket.author) };
        part(format!("THE TICKET NOW{by}"), &ticket.title, &ticket.text);
        if self.read_only {
            return out;
        }
        match todo {
            Some(todo) => part(format!("WHAT {} KEEPS", todo.id), &todo.title, &todo.body),
            None => part("ITS REQUEST".into(), "It is gone.", ""),
        }
        out.pop();
        out
    }
}

fn draw_new_text(app: &mut App, buf: &mut Buffer, screen: Rect, form: &NewText, ctx: &mut Ctx) -> Rect {
    let rect = centered(screen, screen.width.saturating_sub(8).min(100), screen.height.saturating_sub(4).min(34));
    panel(buf, rect, &truncate(&format!("Ticket {} has a new text", form.key), (rect.width as usize).saturating_sub(8)));
    let (x, w) = (rect.x as i32 + 3, (rect.width as usize).saturating_sub(6));
    let (lines, room) = (form.lines(app, w), (rect.height as usize).saturating_sub(6).max(1));
    let end = lines.len().saturating_sub(room);
    app.tasks.text_end = end;
    let scroll = form.scroll.min(end);
    for (i, (line, style)) in lines.iter().skip(scroll).take(room).enumerate() {
        text_at(buf, x, rect.y as i32 + 2 + i as i32, line, *style, rect);
    }
    let y = rect.bottom() as i32 - 3;
    let hint = if form.read_only { "No request was made. Close to return to the list." } else { "Agents read the new text only when you take it." };
    text_at(buf, x, y, hint, fg(MUTED), rect);
    if end > 0 {
        let more = format!(" {} {}/{} ", if scroll < end { "↓" } else { "↑" }, scroll + 1, end + 1);
        text_at(buf, rect.right() as i32 - 3 - text_width(&more) as i32, y, &more, fg(MUTED), rect);
    }
    let ready = !form.read_only && matches!(form.ticket, TicketText::Got(_));
    let mut at = x;
    for (i, label) in NEW_TEXT.iter().enumerate().filter(|(i, _)| ready || *i == 2) {
        at = button(buf, ctx, at, rect.bottom() as i32 - 2, label, form.focus == i, false, i, rect);
    }
    rect
}

/// Sends a connect form, or keeps it with why not.
fn submit_connect(app: &mut App, form: &mut ConnectForm) -> Outcome {
    match form.op() {
        Ok(op) if sources::send(app, &op) => {
            if let SourceOp::Connect { name, .. } = op {
                app.tasks.new_chat = form.chat.then_some(name);
            }
            Outcome::Close
        }
        Ok(_) => {
            form.error = app.notice.as_ref().map(|n| n.text.clone());
            Outcome::Keep
        }
        Err((field, why)) => {
            (form.focus, form.error) = (field, Some(why));
            Outcome::Keep
        }
    }
}

/// `+ New board for this group`: a board named after the group, linked to it
/// (when the name is taken: a prompt for another).
fn new_group_board(app: &mut App, group: &str) {
    let name = app.doc.group(group).map(|g| g.name.clone()).unwrap_or_else(|| "Todos".into());
    let op = TodoOp::AddBoard { name, prefix: None, parent: None, groups: vec![group.to_owned()], x: None, y: None };
    match book::apply(app, op) {
        Some(applied) => {
            if let Some(created) = applied.created {
                app.navigate(crate::spaces::Space::Tasks, crate::spaces::NavTarget::Board(created));
            }
        }
        None => flows::ask(app, Ask::NewBoard { group: Some(group.to_owned()), parent: None }),
    }
}

fn text_at(buf: &mut Buffer, x: i32, y: i32, text: &str, style: Style, clip: Rect) -> i32 {
    put(buf, x, y, text, style.bg(MODAL), clip)
}

pub fn draw(app: &mut App, buf: &mut Buffer, screen: Rect, dialog: &Dialog, ctx: &mut Ctx) -> (Rect, Option<(u16, u16)>) {
    match dialog {
        Dialog::Info { title, lines } => {
            let width = lines.iter().map(|l| text_width(l)).max().unwrap_or(20).max(title.len()).max(40) as u16 + 6;
            let rect = centered(screen, width, lines.len() as u16 + 6);
            panel(buf, rect, title);
            for (i, line) in lines.iter().enumerate() {
                text_at(buf, rect.x as i32 + 3, rect.y as i32 + 2 + i as i32, line, fg(TEXT), rect);
            }
            button(buf, ctx, rect.x as i32 + 3, rect.bottom() as i32 - 2, "OK", true, true, 0, rect);
            (rect, None)
        }
        Dialog::Prompt(prompt) => {
            let rect = centered(screen, 72, 8);
            panel(buf, rect, &truncate(&prompt.title, 64));
            let (x, w) = (rect.x as i32 + 3, rect.width as i32 - 6);
            let cursor = field(buf, x, rect.y as i32 + 2, w, &prompt.input, true, "", rect);
            match &prompt.error {
                Some(error) => text_at(buf, x, rect.y as i32 + 3, &truncate(error, w as usize), fg(NEGATIVE), rect),
                None => text_at(buf, x, rect.y as i32 + 3, &truncate(&prompt.hint, w as usize), fg(MUTED), rect),
            };
            let y = rect.bottom() as i32 - 2;
            let next = button(buf, ctx, x, y, "OK", false, true, 0, rect);
            button(buf, ctx, next, y, "Cancel", false, false, 1, rect);
            (rect, cursor)
        }
        Dialog::NewTodo(form) => draw_new_todo(app, buf, screen, form, ctx),
        Dialog::Checks(checks) => draw_checks(buf, screen, checks, ctx),
        Dialog::Body { id } => {
            let rect = centered(screen, screen.width.saturating_sub(8).min(110), screen.height.saturating_sub(4).min(36));
            panel(buf, rect, &app.key_policy.label(&format!("Body of {id} · Ctrl+S saves · Esc closes")));
            let area = Rect::new(rect.x + 2, rect.y + 1, rect.width.saturating_sub(4), rect.height.saturating_sub(4));
            app.tasks.body_area = area;
            let cursor = match app.tasks.body.as_mut() {
                Some((_, editor)) => editor.draw(buf, area, true),
                None => None,
            };
            let y = rect.bottom() as i32 - 2;
            let next = button(buf, ctx, rect.x as i32 + 3, y, "Save", false, true, 0, rect);
            button(buf, ctx, next, y, "Cancel", false, false, 1, rect);
            (rect, cursor)
        }
        Dialog::Peek { id } => (draw_peek(app, buf, screen, id), None),
        Dialog::Pick(picker) => draw_picker(buf, screen, picker, ctx),
        Dialog::Connect(form) => draw_connect(buf, screen, form, ctx),
        Dialog::Chat(form) => chat::draw(app, buf, screen, form, ctx),
        Dialog::NewText(form) => (draw_new_text(app, buf, screen, form, ctx), None),
    }
}

fn draw_new_todo(app: &App, buf: &mut Buffer, screen: Rect, form: &NewTodoForm, ctx: &mut Ctx) -> (Rect, Option<(u16, u16)>) {
    let rect = centered(screen, 74, 13);
    let place = book(app)
        .and_then(|b| b.board(&form.lane).map(|lane| (lane.name.clone(), b.root(&form.lane).map(|r| r.status_name(form.status)).unwrap_or_else(|| form.status.label().to_owned()))))
        .map(|(lane, column)| match form.level {
            None => format!("New todo · {lane} › {column}"),
            Some(level @ (Level::Goal | Level::Request)) => {
                let word = if level == Level::Goal { "Goal" } else { "Request" };
                match form.parent.as_deref().and_then(|p| book(app).and_then(|b| b.todo(p))) {
                    Some(goal) => format!("{word} in “{}”", goal.title),
                    None => format!("{word} on “{lane}”"),
                }
            }
            Some(_) => format!("Step · {lane} › {column}"),
        })
        .unwrap_or_else(|| "New todo".into());
    panel(buf, rect, &truncate(&place, 66));
    let (x, y0) = (rect.x as i32 + 3, rect.y as i32 + 2);
    let label = |buf: &mut Buffer, y: i32, text: &str, focused: bool| text_at(buf, x, y, text, if focused { bold(ACCENT) } else { fg(GRAY) }, rect);
    label(buf, y0, "Title", form.focus == 0);
    let cursor = field(buf, x + 10, y0, rect.width as i32 - 16, &form.title, form.focus == 0, "What is to be done", rect);
    ctx.hit(Rect::new((x + 10) as u16, y0 as u16, (rect.width as i32 - 16).max(0) as u16, 1), AppHit::Toggle("title"));
    label(buf, y0 + 2, "Type", form.focus == 1);
    let mut cx = x + 10;
    let mut cy = y0 + 2;
    for (i, kind) in TodoType::ALL.iter().enumerate() {
        let text = format!(" {} {} ", type_glyph(*kind), kind.word());
        let w = text_width(&text) as i32;
        if cx + w > rect.right() as i32 - 3 {
            cx = x + 10;
            cy += 1;
        }
        let on = *kind == form.kind;
        let style = if on { bold(ratatui::style::Color::Black).bg(type_color(*kind)) } else { fg(type_color(*kind)).bg(PANEL_HI) };
        put(buf, cx, cy, &text, style, rect);
        ctx.hit(Rect::new(cx as u16, cy as u16, w as u16, 1), AppHit::ListRow(i));
        cx += w + 1;
    }
    let py = cy + 2;
    label(buf, py, "Priority", form.focus == 2);
    let mut cx = x + 10;
    for (i, priority) in Priority::ALL.iter().enumerate() {
        let text = if priority.marks().is_empty() { format!(" {} ", priority.word()) } else { format!(" {} {} ", priority.marks(), priority.word()) };
        let on = *priority == form.priority;
        let style = if on { bold(ratatui::style::Color::Black).bg(ACCENT) } else { fg(TEXT).bg(PANEL_HI) };
        let end = put(buf, cx, py, &text, style, rect);
        ctx.hit(Rect::new(cx as u16, py as u16, (end - cx) as u16, 1), AppHit::Chip(i));
        cx = end + 1;
    }
    if let Some(error) = &form.error {
        text_at(buf, x, py + 2, &truncate(error, (rect.width as usize).saturating_sub(6)), fg(NEGATIVE), rect);
    } else {
        text_at(buf, x, py + 2, "Tab: next field · ←/→: type, priority · Enter: create", fg(MUTED), rect);
    }
    let by = rect.bottom() as i32 - 2;
    let next = button(buf, ctx, x, by, "Create", form.focus == 3, true, 0, rect);
    button(buf, ctx, next, by, "Cancel", form.focus == 4, false, 1, rect);
    (rect, cursor)
}

fn draw_picker(buf: &mut Buffer, screen: Rect, picker: &Picker, ctx: &mut Ctx) -> (Rect, Option<(u16, u16)>) {
    let found = picker.found();
    let visible = picker.items.len().clamp(1, PICKS).min(screen.height.saturating_sub(9) as usize).max(1);
    let rect = centered(screen, 74, visible as u16 + 7);
    panel(buf, rect, &truncate(&picker.title, 66));
    let (x, w) = (rect.x as i32 + 3, rect.width as i32 - 6);
    let cursor = field(buf, x, rect.y as i32 + 2, w, &picker.filter, true, "", rect);
    let scroll = picker.sel.saturating_sub(visible - 1);
    if found.is_empty() {
        text_at(buf, x, rect.y as i32 + 4, "Nothing matches.", fg(MUTED), rect);
    }
    for (row, (label, hint, _)) in found.iter().enumerate().skip(scroll).take(visible) {
        let y = rect.y as i32 + 4 + (row - scroll) as i32;
        let lit = row == picker.sel;
        let bg = if lit { PANEL_HI } else { MODAL };
        fill(buf, x - 1, y, w + 2, 1, Style::default().bg(bg), rect);
        let mark = if lit { "▸ " } else { "  " };
        let hint_w = text_width(hint) as i32;
        put(buf, x, y, &truncate(&format!("{mark}{label}"), (w - hint_w - 1).max(0) as usize), if lit { bold(SELECT) } else { fg(TEXT) }.bg(bg), rect);
        put(buf, x + w - hint_w, y, hint, fg(MUTED).bg(bg), rect);
        ctx.hit(Rect::new((x - 1) as u16, y as u16, (w + 2) as u16, 1), AppHit::ListRow(row));
    }
    text_at(buf, x, rect.bottom() as i32 - 2, "Type to filter · ↑/↓ · Enter: choose · Esc: close", fg(MUTED), rect);
    (rect, cursor)
}

fn draw_connect(buf: &mut Buffer, screen: Rect, form: &ConnectForm, ctx: &mut Ctx) -> (Rect, Option<(u16, u16)>) {
    // A chat has the last field only.
    let skip = if form.chat { 2 } else { 0 };
    let rect = centered(screen, 74, if form.chat { 10 } else { 14 });
    panel(buf, rect, if form.chat { "Connect a chat" } else { "Connect a source" });
    let (x, w) = (rect.x as i32 + 3, rect.width as i32 - 16);
    let mut cursor = None;
    let label = |buf: &mut Buffer, y: i32, text: &str, focused: bool| text_at(buf, x, y, text, if focused { bold(ACCENT) } else { fg(GRAY) }, rect);
    for (i, (name, example)) in CONNECT.iter().enumerate().skip(skip) {
        let example = &if form.chat { "as the program that reads it names it" } else { *example };
        let y = rect.y as i32 + 2 + 2 * (i - skip) as i32;
        label(buf, y, name, form.focus == i);
        cursor = field(buf, x + 10, y, w, &form.fields[i], form.focus == i, example, rect).filter(|_| form.focus == i).or(cursor);
        ctx.hit(Rect::new((x + 10) as u16, y as u16, w.max(0) as u16, 1), AppHit::ListRow(i));
    }
    let y = rect.y as i32 + 8 - 2 * skip as i32;
    label(buf, y, "Board", form.focus == 3);
    let board = form.boards.get(form.board).map(|b| b.1.as_str()).unwrap_or_default();
    text_at(buf, x + 10, y, &truncate(&format!("‹ {board} ›"), w.max(0) as usize), if form.focus == 3 { bold(SELECT) } else { fg(TEXT) }, rect);
    ctx.hit(Rect::new((x + 10) as u16, y as u16, w.max(0) as u16, 1), AppHit::ListRow(3));
    let (note, style) = match &form.error {
        Some(error) => (error.as_str(), fg(NEGATIVE)),
        None if form.chat => ("Then you see its command, and you name your accounts.", fg(MUTED)),
        None => ("It only reads. The sign-in is the one on the service's machine.", fg(MUTED)),
    };
    text_at(buf, x, y + 2, &truncate(note, (rect.width as usize).saturating_sub(6)), style, rect);
    let by = rect.bottom() as i32 - 2;
    let next = button(buf, ctx, x, by, "Connect", form.focus == 4, true, 0, rect);
    button(buf, ctx, next, by, "Cancel", form.focus == 5, false, 1, rect);
    (rect, cursor)
}

fn draw_checks(buf: &mut Buffer, screen: Rect, checks: &Checks, ctx: &mut Ctx) -> (Rect, Option<(u16, u16)>) {
    let rows = checks.rows().max(1);
    let visible = rows.min(screen.height.saturating_sub(10) as usize).max(1);
    let rect = centered(screen, 64, visible as u16 + 7);
    panel(buf, rect, &truncate(&checks.title, 56));
    let x = rect.x as i32 + 3;
    let w = (rect.width as usize).saturating_sub(6);
    let scroll = checks.sel.saturating_sub(visible - 1);
    if checks.items.is_empty() && !checks.new_board {
        text_at(buf, x, rect.y as i32 + 2, "Nothing to link yet.", fg(MUTED), rect);
    }
    for row in scroll..(scroll + visible).min(checks.rows()) {
        let y = rect.y as i32 + 2 + (row - scroll) as i32;
        let lit = row == checks.sel;
        let bg = if lit { PANEL_HI } else { MODAL };
        fill(buf, x - 1, y, w as i32 + 2, 1, Style::default().bg(bg), rect);
        let text = match checks.items.get(row) {
            Some((_, label, _, on)) => format!("{} {}", if *on { "[x]" } else { "[ ]" }, label),
            None => "+ New board for this group".to_owned(),
        };
        let style = if checks.items.get(row).is_none() { bold(ACCENT) } else if lit { bold(SELECT) } else { fg(TEXT) };
        put(buf, x, y, &truncate(&text, w), style.bg(bg), rect);
        ctx.hit(Rect::new((x - 1) as u16, y as u16, (w + 2) as u16, 1), AppHit::ListRow(row));
    }
    text_at(buf, x, rect.bottom() as i32 - 4, "Space or click: tick · Enter: save", fg(MUTED), rect);
    let by = rect.bottom() as i32 - 2;
    let next = button(buf, ctx, x, by, "Save", false, true, 0, rect);
    button(buf, ctx, next, by, "Cancel", false, false, 1, rect);
    (rect, None)
}

fn draw_peek(app: &App, buf: &mut Buffer, screen: Rect, id: &str) -> Rect {
    let rect = centered(screen, 64, 16);
    let Some(book) = book(app) else {
        panel(buf, rect, id);
        return rect;
    };
    let Some(todo) = book.todo(id) else {
        panel(buf, rect, id);
        text_at(buf, rect.x as i32 + 3, rect.y as i32 + 2, "This todo is gone.", fg(MUTED), rect);
        return rect;
    };
    let status = book.root(&todo.board).map(|b| b.status_name(todo.status)).unwrap_or_else(|| todo.status.label().to_owned());
    panel(buf, rect, &format!("{} {} · {} · {}", type_glyph(todo.kind), todo.id, todo.kind.word(), status));
    let (x, w) = (rect.x as i32 + 3, (rect.width as usize).saturating_sub(6));
    let mut y = rect.y as i32 + 2;
    for line in super::canvas::wrap(&todo.title, w, 2) {
        text_at(buf, x, y, &line, bold(TEXT), rect);
        y += 1;
    }
    let mut facts = Vec::new();
    if !todo.priority.marks().is_empty() {
        facts.push(format!("{} {}", todo.priority.marks(), todo.priority.word()));
    }
    let (done, all) = todo.checked();
    if all > 0 {
        facts.push(format!("☑ {done}/{all}"));
    }
    if todo.claimed_by.is_some() {
        facts.push(format!("claimed by {}", book::session_name(app, todo)));
    }
    if book.is_blocked(todo) {
        facts.push("⚑ blocked".into());
    }
    text_at(buf, x, y + 1, &truncate(&facts.join(" · "), w), fg(GRAY), rect);
    let body = if todo.body.trim().is_empty() { todo.proposal.as_ref().map(|p| p.why.clone()).unwrap_or_default() } else { todo.body.clone() };
    for (i, line) in body.lines().filter(|l| !l.trim().is_empty()).take(7).enumerate() {
        text_at(buf, x, y + 3 + i as i32, &truncate(line, w), fg(TEXT), rect);
    }
    text_at(buf, x, rect.bottom() as i32 - 2, "Enter: details · any other key closes", fg(MUTED), rect);
    rect
}

/// Submits a prompt: closes it, or keeps it with why not.
fn submit_prompt(app: &mut App, prompt: &mut Prompt) -> Outcome {
    let text = prompt.input.text.clone();
    match submit(app, &prompt.ask.clone(), &text) {
        Ok(()) => Outcome::Close,
        Err(why) => {
            prompt.error = Some(why);
            Outcome::Keep
        }
    }
}

/// Creates the todo: selects it and shows its card, or keeps the dialog with why not.
fn submit_new(app: &mut App, form: &mut NewTodoForm) -> Outcome {
    if form.title.text.trim().is_empty() {
        form.error = Some("Type a title first.".into());
        form.focus = 0;
        return Outcome::Keep;
    }
    match book::apply(app, form.op()) {
        Some(applied) => {
            if let Some(id) = applied.created {
                if let Some(view) = book(app).map(|b| views::for_todo(b, &id)) {
                    views::show(app, view);
                }
                app.tasks.list_follow = true;
                flows::select_todo(app, &id, false, true);
            }
            Outcome::Close
        }
        None => {
            form.error = app.notice.as_ref().map(|n| n.text.clone());
            Outcome::Keep
        }
    }
}

fn save_checks(app: &mut App, checks: &Checks) -> Outcome {
    for op in checks.ops() {
        book::apply(app, op);
    }
    Outcome::Close
}

/// Keeps the body: an `Update` with it (`close`: and closes the editor).
fn save_body(app: &mut App, id: &str, close: bool) -> Outcome {
    let Some(text) = app.tasks.body.as_ref().map(|(_, e)| e.text()) else { return Outcome::Close };
    if book::apply(app, TodoOp::Update(Box::new(TodoUpdate { id: id.to_owned(), body: Some(text), ..Default::default() }))).is_some() {
        if let Some((_, editor)) = app.tasks.body.as_mut() {
            editor.mark_saved();
        }
        if close {
            app.tasks.body = None;
            return Outcome::Close;
        }
    }
    Outcome::Keep
}

fn close_body(app: &mut App) -> Outcome {
    if app.tasks.body.take().is_some_and(|(_, e)| e.is_dirty()) {
        app.notify(app.key_policy.label("The body was not saved (Ctrl+S saves).").into_owned(), false);
    }
    Outcome::Close
}

pub fn key(app: &mut App, dialog: &mut Dialog, key: KeyEvent) -> Outcome {
    let back = key.code == KeyCode::BackTab || (key.code == KeyCode::Tab && key.modifiers.contains(Modifiers::SHIFT));
    match dialog {
        Dialog::Info { .. } => match key.code {
            KeyCode::Esc | KeyCode::Enter => Outcome::Close,
            _ => Outcome::Keep,
        },
        Dialog::Prompt(prompt) => match key.code {
            KeyCode::Esc => Outcome::Close,
            KeyCode::Enter => submit_prompt(app, prompt),
            _ => {
                prompt.input.handle(&key);
                prompt.error = None;
                Outcome::Keep
            }
        },
        Dialog::NewTodo(form) => {
            let step = |i: usize, n: usize, forward: bool| if forward { (i + 1) % n } else { (i + n - 1) % n };
            match key.code {
                KeyCode::Esc => return Outcome::Close,
                KeyCode::Enter if form.focus == 4 => return Outcome::Close,
                KeyCode::Enter => return submit_new(app, form),
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Down | KeyCode::Up => form.focus = step(form.focus, 5, !back && key.code != KeyCode::Up),
                KeyCode::Left | KeyCode::Right if form.focus == 1 => {
                    let i = TodoType::ALL.iter().position(|k| *k == form.kind).unwrap_or(0);
                    form.kind = TodoType::ALL[step(i, TodoType::ALL.len(), key.code == KeyCode::Right)];
                }
                KeyCode::Left | KeyCode::Right if form.focus == 2 => {
                    let i = Priority::ALL.iter().position(|p| *p == form.priority).unwrap_or(0);
                    form.priority = Priority::ALL[step(i, Priority::ALL.len(), key.code == KeyCode::Right)];
                }
                KeyCode::Left | KeyCode::Right if form.focus >= 3 => form.focus = if form.focus == 3 { 4 } else { 3 },
                _ if form.focus == 0 => {
                    form.title.handle(&key);
                    form.error = None;
                }
                _ => {}
            }
            Outcome::Keep
        }
        Dialog::Checks(checks) => {
            let rows = checks.rows();
            match key.code {
                KeyCode::Esc => Outcome::Close,
                KeyCode::Up => {
                    checks.sel = checks.sel.saturating_sub(1);
                    Outcome::Keep
                }
                KeyCode::Down | KeyCode::Tab => {
                    checks.sel = (checks.sel + 1).min(rows.saturating_sub(1));
                    Outcome::Keep
                }
                KeyCode::Char(' ') => {
                    let row = checks.sel;
                    toggle(checks, row);
                    Outcome::Keep
                }
                KeyCode::Enter if checks.new_board && checks.sel == checks.items.len() => {
                    let group = match &checks.what {
                        ChecksFor::GroupBoards(group) => group.clone(),
                        ChecksFor::BoardGroups(_) | ChecksFor::Labels => return Outcome::Keep,
                    };
                    save_checks(app, checks);
                    new_group_board(app, &group);
                    Outcome::Close
                }
                KeyCode::Enter => save_checks(app, checks),
                _ => Outcome::Keep,
            }
        }
        Dialog::Body { id } => {
            let id = id.clone();
            if key.code == KeyCode::Esc {
                return close_body(app);
            }
            let policy = app.key_policy;
            let outcome = match app.tasks.body.as_mut() {
                Some((_, editor)) => editor.key(&policy.edit(key)),
                None => return Outcome::Close,
            };
            match outcome {
                crate::editor::Outcome::Save => save_body(app, &id, false),
                crate::editor::Outcome::Copy(text) | crate::editor::Outcome::Cut(text) => {
                    app.copy_to_clipboard(&text);
                    Outcome::Keep
                }
                _ => Outcome::Keep,
            }
        }
        Dialog::Pick(picker) => match key.code {
            KeyCode::Esc => Outcome::Close,
            KeyCode::Enter => picker.choose(picker.sel).unwrap_or(Outcome::Keep),
            KeyCode::Up => {
                picker.step(-1);
                Outcome::Keep
            }
            KeyCode::Down | KeyCode::Tab => {
                picker.step(1);
                Outcome::Keep
            }
            _ => {
                if picker.filter.handle(&key) {
                    picker.sel = 0;
                }
                Outcome::Keep
            }
        },
        Dialog::Connect(form) => {
            match key.code {
                KeyCode::Esc => return Outcome::Close,
                KeyCode::Enter if form.focus == 5 => return Outcome::Close,
                KeyCode::Enter => return submit_connect(app, form),
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Down | KeyCode::Up => form.step(back || key.code == KeyCode::Up),
                KeyCode::Left | KeyCode::Right if form.focus == 3 => form.turn(key.code == KeyCode::Right),
                KeyCode::Left | KeyCode::Right if form.focus > 3 => form.focus = 9 - form.focus,
                _ => {
                    if let Some(input) = form.fields.get_mut(form.focus) {
                        input.handle(&key);
                        form.error = None;
                    }
                }
            }
            Outcome::Keep
        }
        Dialog::Chat(form) => chat::key(app, form, key),
        Dialog::NewText(form) => {
            let end = app.tasks.text_end;
            let step = |form: &mut NewText, by: usize| form.focus = if !form.read_only && matches!(form.ticket, TicketText::Got(_)) { (form.focus + by) % 3 } else { 2 };
            match key.code {
                KeyCode::Esc => return Outcome::Close,
                KeyCode::Enter => return form.press(form.focus),
                KeyCode::Left | KeyCode::BackTab => step(form, 2),
                KeyCode::Tab if back => step(form, 2),
                KeyCode::Right | KeyCode::Tab => step(form, 1),
                KeyCode::Up => form.turn(-1, end),
                KeyCode::Down => form.turn(1, end),
                KeyCode::PageUp => form.turn(-10, end),
                KeyCode::PageDown => form.turn(10, end),
                KeyCode::Home => form.scroll = 0,
                KeyCode::End => form.scroll = end,
                _ => {}
            }
            Outcome::Keep
        }
        Dialog::Peek { id } => {
            if key.code == KeyCode::Enter {
                flows::show_todo(app, &id.clone(), true);
            }
            Outcome::Close
        }
    }
}

/// Ticks or unticks a checkbox row.
fn toggle(checks: &mut Checks, row: usize) {
    if let Some(item) = checks.items.get_mut(row) {
        item.3 = !item.3;
    }
    checks.sel = row.min(checks.rows().saturating_sub(1));
}

pub fn mouse(app: &mut App, dialog: &mut Dialog, mouse: MouseEvent, hit: Option<AppHit>) -> Outcome {
    let down = mouse.kind == MouseEventKind::Down(MouseButton::Left);
    match dialog {
        Dialog::Info { .. } => match (down, hit) {
            (true, Some(AppHit::Button(0))) => Outcome::Close,
            _ => Outcome::Keep,
        },
        Dialog::Prompt(prompt) => match (down, hit) {
            (true, Some(AppHit::Button(0))) => submit_prompt(app, prompt),
            (true, Some(AppHit::Button(1))) => Outcome::Close,
            _ => Outcome::Keep,
        },
        Dialog::NewTodo(form) => {
            if !down {
                return Outcome::Keep;
            }
            match hit {
                Some(AppHit::Button(0)) => return submit_new(app, form),
                Some(AppHit::Button(1)) => return Outcome::Close,
                Some(AppHit::Toggle("title")) => form.focus = 0,
                Some(AppHit::ListRow(i)) => {
                    form.kind = TodoType::ALL.get(i).copied().unwrap_or(form.kind);
                    form.focus = 1;
                }
                Some(AppHit::Chip(i)) => {
                    form.priority = Priority::ALL.get(i).copied().unwrap_or(form.priority);
                    form.focus = 2;
                }
                _ => {}
            }
            Outcome::Keep
        }
        Dialog::Checks(checks) => match mouse.kind {
            MouseEventKind::ScrollUp => {
                checks.sel = checks.sel.saturating_sub(1);
                Outcome::Keep
            }
            MouseEventKind::ScrollDown => {
                checks.sel = (checks.sel + 1).min(checks.rows().saturating_sub(1));
                Outcome::Keep
            }
            MouseEventKind::Down(MouseButton::Left) => match hit {
                Some(AppHit::Button(0)) => save_checks(app, checks),
                Some(AppHit::Button(1)) => Outcome::Close,
                Some(AppHit::ListRow(row)) if checks.new_board && row == checks.items.len() => {
                    let ChecksFor::GroupBoards(group) = checks.what.clone() else { return Outcome::Keep };
                    save_checks(app, checks);
                    new_group_board(app, &group);
                    Outcome::Close
                }
                Some(AppHit::ListRow(row)) => {
                    toggle(checks, row);
                    Outcome::Keep
                }
                _ => Outcome::Keep,
            },
            _ => Outcome::Keep,
        },
        Dialog::Body { id } => {
            let id = id.clone();
            let area = app.tasks.body_area;
            let inside = crate::paint::rect_contains(area, mouse.column, mouse.row);
            match (mouse.kind, hit) {
                (MouseEventKind::Down(MouseButton::Left), Some(AppHit::Button(0))) => return save_body(app, &id, true),
                (MouseEventKind::Down(MouseButton::Left), Some(AppHit::Button(1))) => return close_body(app),
                _ => {}
            }
            if let Some((_, editor)) = app.tasks.body.as_mut() {
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) if inside => editor.click(area, mouse.column, mouse.row, mouse.modifiers.contains(Modifiers::SHIFT)),
                    MouseEventKind::Drag(MouseButton::Left) => editor.drag(area, mouse.column, mouse.row),
                    MouseEventKind::ScrollUp => editor.scroll(-3),
                    MouseEventKind::ScrollDown => editor.scroll(3),
                    _ => {}
                }
            }
            Outcome::Keep
        }
        Dialog::Pick(picker) => match (mouse.kind, hit) {
            (MouseEventKind::ScrollUp, _) => {
                picker.step(-1);
                Outcome::Keep
            }
            (MouseEventKind::ScrollDown, _) => {
                picker.step(1);
                Outcome::Keep
            }
            (MouseEventKind::Down(MouseButton::Left), Some(AppHit::ListRow(row))) => picker.choose(row).unwrap_or(Outcome::Keep),
            _ => Outcome::Keep,
        },
        Dialog::Connect(form) => match (down, hit) {
            (true, Some(AppHit::Button(0))) => submit_connect(app, form),
            (true, Some(AppHit::Button(1))) => Outcome::Close,
            (true, Some(AppHit::ListRow(row))) => {
                form.focus = row;
                if row == 3 {
                    form.turn(true);
                }
                Outcome::Keep
            }
            _ => Outcome::Keep,
        },
        Dialog::Chat(form) => chat::mouse(app, form, mouse, hit),
        Dialog::NewText(form) => {
            let end = app.tasks.text_end;
            match (mouse.kind, hit) {
                (MouseEventKind::ScrollUp, _) => form.turn(-3, end),
                (MouseEventKind::ScrollDown, _) => form.turn(3, end),
                (MouseEventKind::Down(MouseButton::Left), Some(AppHit::Button(i))) => return form.press(i),
                _ => {}
            }
            Outcome::Keep
        }
        Dialog::Peek { .. } => {
            if matches!(mouse.kind, MouseEventKind::Down(_)) { Outcome::Close } else { Outcome::Keep }
        }
    }
}

pub fn text(app: &mut App, dialog: &mut Dialog, text: &str) {
    match dialog {
        Dialog::Prompt(prompt) => {
            prompt.input.insert(text);
            prompt.error = None;
        }
        Dialog::NewTodo(form) => {
            form.focus = 0;
            form.title.insert(text);
            form.error = None;
        }
        Dialog::Pick(picker) => {
            picker.filter.insert(text);
            picker.sel = 0;
        }
        Dialog::Connect(form) => {
            if let Some(input) = form.fields.get_mut(form.focus) {
                input.insert(text);
                form.error = None;
            }
        }
        Dialog::Chat(form) => chat::text(form, text),
        Dialog::Body { .. } => {
            if let Some((_, editor)) = app.tasks.body.as_mut() {
                editor.insert_text(text);
            }
        }
        _ => {}
    }
}
