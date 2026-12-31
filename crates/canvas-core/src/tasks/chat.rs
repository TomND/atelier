//! A connected chat: the command that hands its messages over, which of its
//! accounts are the person, a test message, and the end of the connection.
//! The accounts stand in the factory's file. This window proposes them there;
//! they count after the approval of the file on the Factory page.

use canvas_model::todos::{Status, account_id};
use canvas_model::works::keeper::trust::{SAME_RIGHTS, STILL_ASKS};
use canvas_model::works::sources::{ChatOwner, ChatView, SourceOp, SourceSummary, chat_origin};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::book::book;
use super::{Action, Dialog, flows, sources, views};
use crate::app::{App, AppEvent};
use crate::dialogs::{Action as AppAction, Confirm, Hit as AppHit, Modal, TextInput};
use crate::input::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use crate::modals::Outcome;
use crate::paint::{ACCENT, ATTENTION, GRAY, MODAL, MUTED, NEGATIVE, TEXT, bold, fg, put, truncate};
use crate::rpc::{Request, Response};
use crate::ui_modals::{Ctx, button, centered, field, panel};

/// Accounts of a chat at most (the service has the same limit).
const MAX_ROWS: usize = 20;
/// Rows of accounts that show at once.
const SHOWN: usize = 4;

/// What the service said about the chat.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    Asked,
    Got(Box<ChatView>),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct ChatForm {
    pub source: String,
    pub seen: Seen,
    /// The accounts as they are typed, and whether each is accepted at once.
    /// The last row is empty.
    pub rows: Vec<(TextInput, bool)>,
    /// Two for each row (the account, its mark), then the buttons.
    pub focus: usize,
    pub error: Option<String>,
    /// Somebody typed after the last answer: another answer leaves the rows.
    changed: bool,
    /// The accounts were sent: the next answer says what became of them.
    sent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Press {
    Save,
    Test,
    Approve,
    Disconnect,
    Close,
}

impl ChatForm {
    pub fn new(source: &str) -> Self {
        ChatForm { source: source.to_owned(), seen: Seen::Asked, rows: Vec::new(), focus: 0, error: None, changed: false, sent: false }
    }

    fn view(&self) -> Option<&ChatView> {
        if let Seen::Got(view) = &self.seen { Some(view) } else { None }
    }

    /// The service's answer.
    pub fn take(&mut self, seen: Seen) {
        if self.changed && self.view().is_some() {
            return;
        }
        self.seen = seen;
        let view = self.view().filter(|v| !v.seen.is_empty());
        let rows = view.map(|v| v.owners.iter().map(|o| (TextInput::new(&o.account), o.at_once)).collect());
        let named = rows.is_some();
        self.rows = rows.unwrap_or_default();
        if named {
            self.grow();
        }
        self.focus = self.focus.min(self.places() - 1);
    }

    /// One empty row at the end, for the next account.
    fn grow(&mut self) {
        if self.rows.last().is_none_or(|(input, _)| !input.text.trim().is_empty()) && self.rows.len() < MAX_ROWS {
            self.rows.push((TextInput::default(), false));
        }
    }

    fn buttons(&self) -> Vec<(Press, &'static str)> {
        let mut out = Vec::new();
        if !self.rows.is_empty() {
            out.push((Press::Save, "Save accounts"));
        }
        if self.view().is_some_and(|v| v.waits) {
            out.push((Press::Approve, "Approve…"));
        }
        out.extend([(Press::Test, "Test message"), (Press::Disconnect, "Disconnect…"), (Press::Close, "Close")]);
        out
    }

    fn places(&self) -> usize {
        2 * self.rows.len() + self.buttons().len()
    }

    fn edited(&mut self) {
        self.changed = true;
        self.error = None;
        self.grow();
    }

    fn mark(&mut self, row: usize) {
        if let Some((input, on)) = self.rows.get_mut(row).filter(|(input, _)| !input.text.trim().is_empty()) {
            *on = !*on;
            input.cursor = input.text.chars().count();
            self.edited();
        }
    }

    /// The accounts that are typed; `Err`: the row, and why.
    fn owners(&self) -> Result<Vec<ChatOwner>, (usize, String)> {
        let mut out: Vec<ChatOwner> = Vec::new();
        for (row, (input, at_once)) in self.rows.iter().enumerate().filter(|(_, (input, _))| !input.text.trim().is_empty()) {
            let Some(account) = account_id(&input.text) else { return Err((row, "Write the id that the chat gives to the account, not the name that it shows.".into())) };
            if out.iter().any(|o| o.account == account) {
                return Err((row, "This account is here twice.".into()));
            }
            out.push(ChatOwner { account, at_once: *at_once, ..Default::default() });
        }
        Ok(out)
    }

    /// What is true of a row now, with a sign and words.
    fn state(&self, row: usize) -> &'static str {
        let Some((input, at_once)) = self.rows.get(row).filter(|(input, _)| !input.text.trim().is_empty()) else { return "" };
        match self.view().and_then(|v| v.owners.iter().find(|o| o.account == input.text.trim())) {
            Some(o) if o.at_once != *at_once => "○ not saved",
            Some(o) if o.counts && o.counts_at_once == o.at_once => "✓ counts",
            Some(_) => "◆ after your approval",
            None => "○ not saved",
        }
    }
}

fn source<'a>(app: &'a App, id: &str) -> Option<&'a SourceSummary> {
    app.bus.sources.as_deref().unwrap_or_default().iter().find(|s| s.id == id)
}

/// Its messages that wait in the intake.
pub(super) fn waiting(app: &App, name: &str) -> usize {
    let origin = chat_origin(name);
    book(app).map_or(0, |b| b.todos.iter().filter(|t| t.status == Status::Proposed && t.origin.as_ref().is_some_and(|o| o.source == origin)).count())
}

/// When the last message came, and how many wait.
pub(super) fn facts(app: &App, source: &SourceSummary, now: u64) -> String {
    let last = source.last_ms.map_or("no message came yet".to_owned(), |ms| format!("last message {} ago", views::span(now.saturating_sub(ms))));
    let waiting = match waiting(app, &source.name) {
        0 => String::new(),
        n => format!(" · {n} in the intake for you"),
    };
    format!("{last}{waiting}")
}

/// Opens the dialog of a connected chat.
pub(super) fn open(app: &mut App, id: &str) {
    if source(app, id).is_none_or(|s| !s.chat) {
        return app.notify("That chat is not connected any more.", false);
    }
    flows::push(app, Dialog::Chat(ChatForm::new(id)));
    ask(app, id);
}

/// A chat that this window connected is there now: its dialog opens.
pub(super) fn came(app: &mut App) {
    let Some(name) = app.tasks.new_chat.clone() else { return };
    let id = app.bus.sources.as_deref().unwrap_or_default().iter().find(|s| s.chat && s.name == name).map(|s| s.id.clone());
    if let Some(id) = id {
        app.tasks.new_chat = None;
        open(app, &id);
    }
}

fn form<'a>(app: &'a mut App, id: Option<&str>) -> Option<&'a mut ChatForm> {
    app.modals.iter_mut().find_map(|modal| match modal {
        Modal::Tasks(dialog) => match &mut **dialog {
            Dialog::Chat(form) if id.is_none_or(|id| form.source == id) => Some(form),
            _ => None,
        },
        _ => None,
    })
}

/// The service answered an operation of this window.
pub(super) fn answered(app: &mut App, ok: bool, message: &str) {
    if !ok {
        app.tasks.new_chat = None;
    }
    let Some(form) = form(app, None) else { return };
    if std::mem::take(&mut form.sent) {
        if ok {
            form.changed = false;
        } else {
            form.error = Some(message.to_owned());
        }
    }
    if ok {
        let id = form.source.clone();
        ask(app, &id);
    }
}

/// Asks the service who the person is in the chat, on a thread.
fn ask(app: &mut App, id: &str) {
    let canvas = app.doc.canvas_id.clone().unwrap_or_default();
    let (backend, tx, source) = (app.backend.clone(), app.app_tx.clone(), id.to_owned());
    std::thread::spawn(move || {
        let got = match backend.call(Request::SourceChat { canvas, source: source.clone() }) {
            Ok(Response::SourceChat(Some(view))) => Seen::Got(view),
            Ok(Response::SourceChat(None)) => Seen::Failed("the chat is not connected any more".into()),
            Ok(Response::Error(why)) => Seen::Failed(why),
            Ok(_) => Seen::Failed("an answer this window cannot read".into()),
            Err(e) => Seen::Failed(format!("{e:#}")),
        };
        let _ = tx.send(AppEvent::Run(Box::new(move |app: &mut App| {
            if let Some(form) = form(app, Some(source.as_str())) {
                form.take(got);
                app.needs_draw = true;
            }
        })));
    });
}

/// The end of a connection, after a question.
pub(super) fn disconnect(app: &mut App, id: &str, name: &str) {
    app.modals.push(Modal::Confirm(Confirm {
        title: format!("Disconnect the chat “{}”?", truncate(name, 40)),
        body: vec!["Its accounts leave the factory's file and count no more.".into(), "Its requests stay. A program that still sends messages".into(), "must name a board, and each of them waits for you.".into()],
        buttons: vec![("Disconnect".into(), AppAction::Tasks(Action::Source(SourceOp::Remove { source: id.to_owned() }))), ("Keep it".into(), AppAction::Nothing)],
        sel: 1,
    }));
}

fn press(app: &mut App, form: &mut ChatForm, press: Press) -> Outcome {
    let source = form.source.clone();
    match press {
        Press::Close => Outcome::Close,
        Press::Disconnect => Outcome::CloseAndRun(AppAction::Tasks(Action::RemoveSource(source))),
        Press::Approve => match form.view().map(|v| v.group.clone()) {
            Some(_) if form.changed => {
                form.error = Some("Save the accounts first, then approve the file.".into());
                Outcome::Keep
            }
            Some(group) => Outcome::CloseAndRun(AppAction::Tasks(Action::OpenFactory(group))),
            None => Outcome::Keep,
        },
        Press::Test => {
            sources::send(app, &SourceOp::TestMessage { source });
            Outcome::Keep
        }
        Press::Save => {
            let Some(seen) = form.view().map(|v| v.seen.clone()) else { return Outcome::Keep };
            match form.owners() {
                Ok(owners) => form.sent = sources::send(app, &SourceOp::SetOwners { source, seen, owners }),
                Err((row, why)) => (form.focus, form.error) = (2 * row, Some(why)),
            }
            Outcome::Keep
        }
    }
}

pub(super) fn draw(app: &App, buf: &mut Buffer, screen: Rect, form: &ChatForm, ctx: &mut Ctx) -> (Rect, Option<(u16, u16)>) {
    let source = source(app, &form.source);
    let name = source.map_or("this chat", |s| s.name.as_str());
    let width = 90.min(screen.width.saturating_sub(2)) as usize;
    let w = width.saturating_sub(6);
    let mut lines = Vec::new();
    match source {
        Some(s) => {
            lines.push((format!("{} {} · {}", s.state.glyph(), if s.error.is_empty() { "connected" } else { s.error.as_str() }, facts(app, s, crate::paths::now_ms())), fg(TEXT)));
            let board = book(app).and_then(|b| b.find_board(&s.config.board)).map_or("Its board is gone: connect the chat again".to_owned(), |b| format!("Its requests go to the board {}", b.name));
            let factory = form.view().filter(|v| !v.factory.is_empty()).map(|v| format!(" · factory {}", v.factory)).unwrap_or_default();
            lines.push((format!("{board}{factory}"), fg(TEXT)));
        }
        None => lines.push(("✗ This chat is not connected any more.".into(), bold(NEGATIVE))),
    }
    // What it is, and below it what a person does with it.
    let head = lines.len();
    let mut say = |text: &str, style| lines.extend(views::whole(text, w).into_iter().map(|line| (line, style)));
    say("The program that reads the chat hands each message over with this command:", fg(MUTED));
    say(&format!("atelier intake add --source \"{name}\" --id MESSAGE-ID --person NAME --account ID --link URL --stdin"), fg(GRAY));
    let (mut about, mut problem) = (String::new(), String::new());
    match &form.seen {
        Seen::Asked => about = "Reading the factory's file…".into(),
        Seen::Failed(why) => problem = format!("The accounts could not be read: {why}"),
        Seen::Got(v) => {
            problem.clone_from(&v.problem);
            if v.factory.is_empty() && v.problem.is_empty() {
                about = "This board belongs to no factory. So each message waits in the intake until you accept it, whoever wrote it.".into();
            } else if !form.rows.is_empty() {
                // The same promise stands in the approval of the file.
                about = format!("Without the mark, a message of yours waits in the intake. With it, the message is an accepted request at once, and agents can start. {STILL_ASKS} {SAME_RIGHTS}");
            }
        }
    }
    let error = form.error.as_deref().unwrap_or(&problem);
    let shown = form.rows.len().min(SHOWN);
    let about = views::whole(&about, w);
    let error = views::whole(error, w);
    let list = if shown == 0 { 0 } else { shown + 2 };
    let height = 5 + lines.len() + list + about.len() + error.len() + usize::from(!error.is_empty());
    // Empty lines between the parts, where the screen has room for them.
    let air = usize::from(height + 2 <= screen.height as usize);
    let rect = centered(screen, width as u16, (height + 2 * air) as u16);
    panel(buf, rect, &format!("Chat: {}", truncate(name, 60)));
    let (x, last) = (rect.x as i32 + 3, rect.bottom() as i32 - 3);
    let mut y = rect.y as i32 + 2;
    let text = |buf: &mut Buffer, x: i32, y: i32, line: &str, style: ratatui::style::Style| {
        if y <= last {
            put(buf, x, y, line, style.bg(MODAL), rect);
        }
    };
    // Before all else: why something was not done.
    for line in &error {
        text(buf, x, y, line, bold(NEGATIVE));
        y += 1;
    }
    y += i32::from(!error.is_empty());
    for (n, (line, style)) in lines.iter().enumerate() {
        y += if n == head { air as i32 } else { 0 };
        text(buf, x, y, &truncate(line, w), *style);
        y += 1;
    }
    let mut cursor = None;
    if shown > 0 {
        y += 1;
        text(buf, x, y, &truncate("Your accounts in this chat (the id that the chat gives, not the name)", w), bold(TEXT));
        y += 1;
        let at = (form.focus / 2).min(form.rows.len() - 1);
        let first = (at + 1).saturating_sub(shown).min(form.rows.len() - shown);
        let room = (w as i32 - 48).clamp(8, 32);
        for row in first..first + shown {
            if y > last {
                break;
            }
            let (input, on) = &form.rows[row];
            let focused = form.focus == 2 * row;
            cursor = field(buf, x, y, room, input, focused, "account id", rect).or(cursor);
            ctx.hit(Rect::new(x as u16, y as u16, room as u16, 1), AppHit::ListRow(2 * row));
            if !input.text.trim().is_empty() {
                let mark = if *on { "[x] accept at once" } else { "[ ] accept at once" };
                text(buf, x + room + 2, y, mark, if form.focus == 2 * row + 1 { bold(ACCENT) } else { fg(TEXT) });
                ctx.hit(Rect::new((x + room + 2) as u16, y as u16, 18, 1), AppHit::ListRow(2 * row + 1));
                let state = form.state(row);
                text(buf, x + room + 23, y, state, if state.starts_with('◆') { bold(ATTENTION) } else { fg(GRAY) });
            }
            y += 1;
        }
    }
    y += air as i32;
    for line in &about {
        text(buf, x, y, line, fg(MUTED));
        y += 1;
    }
    let mut at = x;
    for (i, (press, label)) in form.buttons().into_iter().enumerate() {
        at = button(buf, ctx, at, rect.bottom() as i32 - 2, label, form.focus == 2 * form.rows.len() + i, matches!(press, Press::Save | Press::Approve), i, rect);
    }
    (rect, cursor)
}

pub(super) fn key(app: &mut App, form: &mut ChatForm, key: KeyEvent) -> Outcome {
    let (places, rows) = (form.places(), 2 * form.rows.len());
    let back = key.code == KeyCode::BackTab || (key.code == KeyCode::Tab && key.modifiers.contains(Modifiers::SHIFT));
    let on_button = form.focus >= rows;
    match key.code {
        KeyCode::Esc => return Outcome::Close,
        KeyCode::Tab | KeyCode::BackTab => form.focus = (form.focus + if back { places - 1 } else { 1 }) % places,
        KeyCode::Left if on_button => form.focus = form.focus.saturating_sub(1).max(rows),
        KeyCode::Right if on_button => form.focus = (form.focus + 1).min(places - 1),
        KeyCode::Up if on_button => form.focus = rows.saturating_sub(2),
        KeyCode::Up => form.focus = form.focus.checked_sub(2).unwrap_or(form.focus),
        KeyCode::Down if !on_button => form.focus = (form.focus + 2).min(rows),
        KeyCode::Enter | KeyCode::Char(' ') if on_button => {
            if let Some((what, _)) = form.buttons().get(form.focus - rows).copied() {
                return press(app, form, what);
            }
        }
        KeyCode::Enter => return press(app, form, Press::Save),
        KeyCode::Char(' ') if form.focus % 2 == 1 => form.mark(form.focus / 2),
        _ if !on_button && form.focus.is_multiple_of(2) => {
            let before = form.rows[form.focus / 2].0.text.clone();
            form.rows[form.focus / 2].0.handle(&key);
            if form.rows[form.focus / 2].0.text != before {
                form.edited();
            }
        }
        _ => {}
    }
    Outcome::Keep
}

pub(super) fn mouse(app: &mut App, form: &mut ChatForm, mouse: MouseEvent, hit: Option<AppHit>) -> Outcome {
    if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
        return Outcome::Keep;
    }
    match hit {
        Some(AppHit::Button(i)) => match form.buttons().get(i).copied() {
            Some((what, _)) => press(app, form, what),
            None => Outcome::Keep,
        },
        Some(AppHit::ListRow(place)) if place < 2 * form.rows.len() => {
            form.focus = place;
            if place % 2 == 1 {
                form.mark(place / 2);
            }
            Outcome::Keep
        }
        _ => Outcome::Keep,
    }
}

/// Text that was pasted.
pub(super) fn text(form: &mut ChatForm, text: &str) {
    if form.focus.is_multiple_of(2)
        && let Some((input, _)) = form.rows.get_mut(form.focus / 2)
    {
        input.insert(text.trim());
        form.edited();
    }
}
