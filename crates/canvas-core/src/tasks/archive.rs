//! What left the todo book for the archive (`closed.jsonl`, on the service's
//! machine): the sidebar searches it on request, a todo of it opens in the
//! right pane only to read, and *Open again* brings it back. The service reads
//! the file, a page at a time; every question runs on a thread.

use std::time::{Duration, Instant};

use canvas_model::rpc::{Request, Response};
use canvas_model::todos::{self, ClosedPage, ClosedTodo, Todo, TodoBook, TodoOp, same_id};

use super::book::book;
use crate::app::{App, AppEvent, Focus};
use crate::dialogs::TextInput;
use crate::side::{RightDetail, SideView};

/// Before every word that says "archived".
pub(super) const GLYPH: &str = "▣";
/// Pages that one search reads while it finds nothing; then it asks.
const PAGES: usize = 8;
/// How long *Open again* waits for the book that shows the todo.
const OPENING: Duration = Duration::from_secs(10);

/// What the service said.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Got<T> {
    #[default]
    Asked,
    Here(T),
    Failed(String),
}

/// The search below the lists of the sidebar.
#[derive(Clone, Debug)]
pub(crate) struct Search {
    /// The text it is for: another text in the filter needs a new search.
    pub text: String,
    pub todos: Vec<Todo>,
    /// The last page asked for: where the next one starts, if there is more.
    pub page: Got<Option<u64>>,
}

/// What this window knows of the archive.
#[derive(Clone, Debug, Default)]
pub(crate) struct Archive {
    pub search: Option<Search>,
    /// The todo that shows (`None` in it: the file does not have it).
    pub shown: Option<(String, Got<Option<Box<ClosedTodo>>>)>,
    /// *Open again* was pressed for this one.
    opening: Option<(String, Instant)>,
    /// Counts the questions: a late answer does not replace a newer one.
    turn: u64,
}

fn filter(app: &App) -> String {
    app.tasks.filter.text.trim().to_owned()
}

/// How many todos of the book are in the archive.
pub(super) fn count(book: &TodoBook) -> usize {
    book.left.values().map(|left| left.counts(true)).map(|(done, canceled)| done + canceled).sum()
}

/// The search for the text that is in the filter now.
pub(super) fn search(app: &App) -> Option<&Search> {
    app.tasks.archive.search.as_ref().filter(|s| s.text == filter(app))
}

/// Looks in the archive for the text of the filter (none: what came last), or
/// for more of it.
pub(super) fn look(app: &mut App) {
    let text = filter(app);
    let before = match app.tasks.archive.search.as_ref().filter(|s| s.text == text) {
        Some(Search { page: Got::Asked, .. }) => return,
        // The end of it: from the start again, it can have more now.
        Some(Search { page: Got::Here(next), .. }) => *next,
        _ => None,
    };
    match &mut app.tasks.archive.search {
        Some(search) if search.text == text && before.is_some() => search.page = Got::Asked,
        search => *search = Some(Search { text: text.clone(), todos: Vec::new(), page: Got::Asked }),
    }
    app.tasks.archive.turn += 1;
    let turn = app.tasks.archive.turn;
    let (backend, tx, canvas) = (app.backend.clone(), app.app_tx.clone(), app.doc.canvas_id.clone().unwrap_or_default());
    std::thread::spawn(move || {
        let mut page = ClosedPage { todos: Vec::new(), next: before };
        let mut failed = None;
        for _ in 0..PAGES {
            match backend.call(Request::ClosedTodos { canvas: canvas.clone(), find: text.clone(), before: page.next }) {
                Ok(Response::ClosedTodos(one)) => page = one,
                other => failed = Some(why(other)),
            }
            if failed.is_some() || !page.todos.is_empty() || page.next.is_none() {
                break;
            }
        }
        let _ = tx.send(AppEvent::Run(Box::new(move |app: &mut App| {
            if turn != app.tasks.archive.turn {
                return;
            }
            if let Some(search) = &mut app.tasks.archive.search {
                search.todos.extend(page.todos);
                search.page = failed.map_or(Got::Here(page.next), Got::Failed);
                app.needs_draw = true;
            }
        })));
    });
    app.needs_draw = true;
}

fn why(answer: anyhow::Result<Response>) -> String {
    match answer {
        Ok(Response::Error(why)) => why,
        Ok(_) => "an answer this window cannot read".into(),
        Err(e) => format!("{e:#}"),
    }
}

/// Shows what is in the archive under a todo: the search for its id.
pub(super) fn under(app: &mut App, id: &str) {
    app.tasks.filter = TextInput::new(id);
    app.tasks.filter_active = false;
    app.tasks.side_scroll = 0;
    if app.side_view != SideView::Sessions || !app.doc.ui.sidebar_visible {
        app.set_view(SideView::Sessions);
    }
    app.set_focus(Focus::Sidebar);
    look(app);
    // The rows of the last drawing are older than the filter: the last row is the archive's.
    app.tasks.side_sel = usize::MAX;
}

/// A todo that is not on the boards, in the right pane: the service is asked
/// for it once.
pub(super) fn show(app: &mut App, id: &str) {
    if app.right_detail.as_ref() != Some(&RightDetail::Todo(id.to_owned())) {
        app.tasks.detail_scroll = 0;
    }
    app.right_detail = Some(RightDetail::Todo(id.to_owned()));
    // The keys of the lists act on the selected todo: this one is only to read.
    app.tasks.selected = None;
    ask(app, id);
    app.needs_draw = true;
}

/// Asks for a todo unless it is here or on its way.
pub(super) fn ask(app: &mut App, id: &str) {
    if app.tasks.archive.shown.as_ref().is_some_and(|(of, got)| of == id && !matches!(got, Got::Failed(_))) {
        return;
    }
    app.tasks.archive.shown = Some((id.to_owned(), Got::Asked));
    let (backend, tx, canvas, id) = (app.backend.clone(), app.app_tx.clone(), app.doc.canvas_id.clone().unwrap_or_default(), id.to_owned());
    std::thread::spawn(move || {
        let got = match backend.call(Request::ClosedTodo { canvas, id: id.clone() }) {
            Ok(Response::ClosedTodo(one)) => Got::Here(one),
            other => Got::Failed(why(other)),
        };
        let _ = tx.send(AppEvent::Run(Box::new(move |app: &mut App| {
            if let Some((_, shown)) = app.tasks.archive.shown.as_mut().filter(|(of, _)| *of == id) {
                *shown = got;
                app.needs_draw = true;
            }
        })));
    });
}

/// *Open again*: the service brings it back; its next book shows it. Nothing
/// is done here before: this window does not have the whole family.
pub(super) fn open_again(app: &mut App, id: &str) {
    if app.demo || book(app).is_none_or(|b| b.todo(id).is_some()) || opening(app, id) {
        return;
    }
    app.tasks.archive.opening = Some((id.to_owned(), Instant::now()));
    app.bus_action(todos::client_action(&TodoOp::Reopen { id: id.to_owned() }));
    app.needs_draw = true;
}

/// It was asked to come back, and is not here yet.
pub(super) fn opening(app: &App, id: &str) -> bool {
    app.tasks.archive.opening.as_ref().is_some_and(|(of, at)| same_id(of, id) && at.elapsed() < OPENING)
}

/// A new book came: what is in it again is no longer of the archive.
pub(super) fn came(app: &mut App, book: Option<&TodoBook>) {
    let Some(book) = book else { return };
    let here = |id: &str| book.todo(id).is_some();
    let archive = &mut app.tasks.archive;
    archive.shown.take_if(|(id, _)| here(id));
    if let Some((id, _)) = archive.opening.take_if(|(id, _)| here(id)) {
        app.notify(format!("{id} is on the boards again. No work starts on it until you say so."), false);
    }
}

/// The service refused a change of this window.
pub(super) fn refused(app: &mut App) {
    app.tasks.archive.opening = None;
}
