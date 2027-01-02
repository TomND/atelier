//! Finished work that waits for the person's *Good*: a full day has dozens.
//! One question accepts all that show, each one as the person saw it. A filter
//! says which ones show. *Not right* stays for one at a time: it needs words.

use canvas_model::todos::{GOOD_MANY, Seen, TodoOp};
use canvas_model::works::{FactoryPage, NeedKind, NeedView, NoteState, NoteView, ReadyView, RoundView};

use super::queue::{self, Book, Filter};
use super::rows::{Button, clean};
use super::{Action, data, forms};
use crate::app::App;

/// The id of the line of the quiet group.
pub(super) const QUIET: &str = "quiet";

/// One group of finished work, with one *Good* for all of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Group {
    /// Reviews and results outside the rounds.
    Outside,
    /// The same where the worker says that a user sees nothing of it.
    Quiet,
    /// The ready notes of this round.
    Round(String),
}

/// So many titles stand in the question.
const TITLES: usize = 5;
/// How the subject of a verdict for many todos begins.
const MANY: &str = "good:many:";

/// A result that waits for a verdict: the todo as the page shows it.
struct One<'a> {
    todo: &'a str,
    rev: u64,
    title: &'a str,
}

/// A question is never one of these, whatever it asks: only a review is.
fn review(need: &NeedView) -> bool {
    need.kind == NeedKind::Review && !need.todo.is_empty()
}

fn fits(app: &App, book: &Book, todo: &str, title: &str) -> bool {
    book.fits(todo, title, &app.works.finished)
}

/// Whether the list of finished work has a filter.
pub(super) fn filtered(app: &App) -> bool {
    app.works.finished != Filter::default()
}

/// The reviews and the results outside a round that fit the filter.
pub(super) fn shown<'a>(app: &App, page: &'a FactoryPage) -> (Vec<&'a NeedView>, Vec<&'a ReadyView>) {
    let book = Book::new(app, page);
    let needs = page.needs.iter().filter(|n| review(n) && super::queue::source(app, page, &n.id) && fits(app, &book, &n.todo, &n.title)).collect();
    (needs, page.ready.iter().filter(|r| super::queue::source(app, page, &r.id) && fits(app, &book, &r.id, &r.title)).collect())
}

/// What no user sees, says the worker, as far as it fits the filter.
pub(super) fn quiet<'a>(app: &App, page: &'a FactoryPage) -> Vec<&'a ReadyView> {
    let book = Book::new(app, page);
    page.quiet.iter().filter(|r| super::queue::source(app, page, &r.id) && fits(app, &book, &r.id, &r.title)).collect()
}

/// The notes of a round that are ready and fit the filter.
pub(super) fn ready_notes<'a>(app: &App, page: &FactoryPage, round: &'a RoundView) -> Vec<&'a NoteView> {
    let book = Book::new(app, page);
    round.notes.iter().filter(|n| n.state == NoteState::Ready && fits(app, &book, &n.todo, &n.words)).collect()
}

/// What one *Good* for many is about. What has no revision is not in it:
/// nobody could tell whether it changed.
fn list<'a>(app: &App, page: &'a FactoryPage, group: &Group) -> Vec<One<'a>> {
    fn one(r: &ReadyView) -> One<'_> {
        One { todo: &r.id, rev: r.rev, title: &r.title }
    }
    let mut all: Vec<One> = match group {
        Group::Outside => {
            let (needs, ready) = shown(app, page);
            needs.into_iter().map(|n| One { todo: &n.todo, rev: n.rev, title: &n.title }).chain(ready.into_iter().map(one)).collect()
        }
        Group::Quiet => quiet(app, page).into_iter().map(one).collect(),
        Group::Round(round) => {
            let notes = page.rounds.iter().filter(|r| r.id == *round).flat_map(|r| ready_notes(app, page, r));
            notes.map(|n| One { todo: &n.todo, rev: n.rev, title: &n.words }).collect()
        }
    };
    all.retain(|one| one.rev > 0 && !one.todo.is_empty());
    all.truncate(GOOD_MANY);
    all
}

/// The buttons over a list of finished work (empty: one result has its own).
pub(super) fn buttons(app: &App, page: &FactoryPage, group: Group) -> Vec<Button> {
    let n = list(app, page, &group).len();
    // The filter is for both groups.
    let many = n > 1 || group == Group::Outside && page.quiet.len() > 1;
    let mut buttons = Vec::new();
    if n > 1 {
        buttons.push(Button::new(&format!("All of these {n} are good"), Action::GoodAsk(group)));
    }
    if many || filtered(app) {
        buttons.push(Button::new("Filter", Action::FinishedFilter { clear: false }));
    }
    if filtered(app) {
        buttons.push(Button::new("Show all", Action::FinishedFilter { clear: true }));
    }
    buttons
}

/// The filter in words, and the verdict that is on its way.
pub(super) fn words(app: &App, page: &FactoryPage) -> Vec<String> {
    let mut lines = Vec::new();
    if filtered(app) {
        lines.push(format!("Only finished work with this is shown: {}", queue::filter_words(app, &Book::new(app, page), &app.works.finished)));
    }
    if app.works.pending.values().any(|p| p.done.is_none() && p.factory == page.id && p.subject.starts_with(MANY)) {
        lines.push("⋯ Your answer for many results is on its way.".into());
    }
    lines
}

/// The question before one *Good* for many. It is about the results of now, as
/// they are now: what changes or comes later is not in it.
pub(super) fn ask(app: &mut App, group: &Group) {
    let Some(page) = data::current(app) else { return };
    let factory = page.id.clone();
    let all = list(app, page, group);
    let n = all.len();
    if n == 0 {
        return app.notify("The page changed. Look again.", false);
    }
    let mut lines = vec![
        format!("{} accepted as done, each one by itself.", if n == 1 { "1 finished result is".to_owned() } else { format!("{n} finished results are") }),
        "One that changes before your answer stays open. One that comes later is not in this answer.".into(),
    ];
    if *group == Group::Quiet {
        lines.push("The worker says that a user sees nothing of them. Nobody else said it.".into());
    }
    if filtered(app) {
        lines.push(format!("Your filter: {}", queue::filter_words(app, &Book::new(app, page), &app.works.finished)));
    }
    lines.push(String::new());
    lines.extend(all.iter().take(TITLES).map(|one| format!("{}: {}", one.todo, clean(one.title))));
    if n > TITLES {
        lines.push(format!("and {} more", n - TITLES));
    }
    lines.extend([String::new(), "This page cannot take it back. In the Tasks space you can open a todo again.".into()]);
    let todos = all.iter().map(|one| Seen { id: one.todo.to_owned(), rev: one.rev }).collect();
    let title = if n == 1 { "Is this result good?".to_owned() } else { format!("Are these {n} results good?") };
    let yes = if n == 1 { "It is good".to_owned() } else { format!("All {n} are good") };
    super::confirm(app, forms::Confirm::new(&title, lines, &yes, Action::GoodMany { factory, todos }));
}

/// The answer to [`ask`]: the service looks at each one again.
pub(super) fn send(app: &mut App, factory: &str, todos: Vec<Seen>) {
    if data::current(app).is_none_or(|page| page.id != factory) {
        return app.notify("The page shows another factory now. Nothing was sent.", true);
    }
    let subject = format!("{MANY}{}:{}", todos.first().map_or("", |one| one.id.as_str()), todos.len());
    data::send_todo(app, factory, &subject, TodoOp::GoodMany { todos });
}

/// The form of the filter: the goals and boards of the finished work.
pub(super) fn filter_form(app: &App) -> Option<forms::Form> {
    let page = data::current(app)?;
    let reviews = page.needs.iter().filter(|n| review(n)).map(|n| n.todo.as_str()).chain(page.ready.iter().chain(&page.quiet).map(|r| r.id.as_str()));
    let notes = page.rounds.iter().flat_map(|r| &r.notes).filter(|n| n.state == NoteState::Ready).map(|n| n.todo.as_str());
    let (goals, boards) = queue::choices(app, &Book::new(app, page), &reviews.chain(notes).collect::<Vec<_>>());
    Some(forms::Form::filter(&app.works.finished, true, goals, boards))
}
