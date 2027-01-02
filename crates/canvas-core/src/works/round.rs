//! The rounds: a person tried the work and wrote notes; each note stands
//! here, in the person's words, until it has a verdict. Beside them: what was
//! handled without the person, and who decides about what.

use canvas_model::works::{FactoryPage, NoteState, NoteView, RoundView, calm};

use super::overview::{NORMAL, show};
use super::rows::{Button, Item, Rows, Tone, clean, columns};
use super::{Action, Screen, data, finished, needs};
use crate::app::App;
use crate::paint::{GRAY, MUTED, TEXT, fg};
use crate::paths::format_age;

fn open(page: &FactoryPage) -> Vec<&RoundView> {
    let mut rounds: Vec<&RoundView> = page.rounds.iter().collect();
    rounds.sort_by_key(|r| std::cmp::Reverse(r.started_ms));
    rounds
}

fn title(page: &FactoryPage, round: &RoundView) -> String {
    let (label, title) = (calm::round_label(page), clean(&round.title));
    if title.is_empty() { label } else { format!("{label}: {title}") }
}

fn round_buttons(round: &RoundView) -> Vec<Button> {
    vec![Button::new("Add a note", Action::AddNote(round.id.clone())).primary(), Button::new("End round", Action::EndRound(round.id.clone()))]
}

pub fn head(_app: &App, page: &FactoryPage, width: u16) -> Rows {
    let mut rows = Rows::new(width);
    let rounds = open(page);
    let start = Button::new("Start a round", Action::StartRound);
    match rounds.first() {
        Some(round) => {
            let mut buttons = round_buttons(round);
            buttons.push(start);
            rows.title(&title(page, round), buttons);
            rows.text("Your notes, in your words. They go before all goals until each one has your verdict.", fg(GRAY));
        }
        None => {
            rows.title(&calm::round_label(page), Vec::new());
            rows.text("No round is open.", fg(TEXT));
            rows.text("In a round you try the work and write what you see. Each note becomes a request that goes first.", fg(GRAY));
            rows.buttons(vec![start.primary()]);
        }
    }
    rows
}

/// A note as a line: its words, and what to do in its state.
fn line(app: &App, page: &FactoryPage, note: &NoteView, width: u16) -> Item {
    let wide = width >= NORMAL / 2;
    let item = Item {
        id: note.id.clone(),
        glyph: note.state.glyph(),
        text: note.words.clone(),
        open: Some(Action::NoteFacts(note.id.clone())),
        busy: data::busy(app, &note.todo),
        ..Item::default()
    };
    match note.state {
        NoteState::Question => match page.need(&note.need) {
            Some(need) => Item { detail: need.title.clone(), tone: Tone::Needs, buttons: needs::line(app, need, width).buttons, busy: data::busy(app, &need.id), ..item },
            None => Item { tone: Tone::Needs, detail: "A question about it is open.".into(), ..item },
        },
        NoteState::Ready => Item { tone: Tone::Good, detail: if note.try_it.is_empty() { String::new() } else { format!("Try: {}", note.try_it) }, buttons: needs::verdict(&note.todo, true), ..item },
        NoteState::InWork if note.stage.starts_with("? ") => Item { right:clean(&note.stage), tone:Tone::Needs, ..item },
        NoteState::InWork if !note.stage.is_empty() => Item { right: format!("in {}", clean(&note.stage)), ..item },
        NoteState::NotRight => Item { tone: Tone::Wrong, right: if wide { "it goes back to work".into() } else { String::new() }, ..item },
        NoteState::Accepted => Item { tone: Tone::Dim, ..item },
        _ => item,
    }
}

const ORDER: [(NoteState, &str); 7] = [
    (NoteState::Question, "QUESTIONS"),
    (NoteState::Ready, "READY TO TRY"),
    (NoteState::InWork, "IN WORK"),
    (NoteState::Received, "RECEIVED"),
    (NoteState::NotRight, "NOT RIGHT"),
    (NoteState::Accepted, "ACCEPTED"),
    (NoteState::Unknown, "STATE NOT KNOWN"),
];

fn notes(app: &App, page: &FactoryPage, round: &RoundView, rows: &mut Rows) {
    if round.notes.is_empty() {
        rows.text("No notes yet. Write what you see, one note for each thing.", fg(GRAY));
    }
    for (state, heading) in ORDER {
        let mut of: Vec<&NoteView> = round.notes.iter().filter(|n| n.state == state).collect();
        if of.is_empty() {
            continue;
        }
        if state == NoteState::Ready {
            of = finished::ready_notes(app, page, round);
        }
        rows.gap();
        let heading = if state == NoteState::Question && of.len() == 1 { "ONE QUESTION" } else { heading };
        rows.heading_in(if state == NoteState::Question { Tone::Needs } else { Tone::Plain }, heading, Some(of.len() as u32), None);
        if state == NoteState::Ready {
            finished::words(app, page).iter().for_each(|line| rows.text(line, fg(GRAY)));
            if of.is_empty() {
                rows.text("none that fits the filter", fg(MUTED));
            }
            let many = finished::buttons(app, page, finished::Group::Round(round.id.clone()));
            if !many.is_empty() {
                rows.buttons(many);
            }
        }
        for note in of {
            let mut item = line(app, page, note, rows.width);
            if page.feedback_enabled { item.buttons.extend(super::feedback::buttons(page, super::feedback::round_item(note))); }
            rows.item(item);
        }
    }
    let more = (round.total as usize).saturating_sub(round.notes.len());
    if more > 0 {
        rows.text(&format!("and {more} more"), fg(MUTED));
    }
}

/// What was done without the person, and the rules for that.
fn handled(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let mut rows = Rows::new(width);
    let total = page.handled_total.max(page.handled.len() as u32);
    rows.heading("HANDLED WITHOUT YOU", Some(total), None);
    if total == 0 {
        rows.text("nothing", fg(MUTED));
    } else if page.handled.len() < total as usize {
        rows.text(&format!("{} of {total} are shown.", page.handled.len()), fg(MUTED));
    }
    for h in &page.handled {
        let check = page.check.iter().any(|c| c.id == h.id);
        let button = if h.undo { Some(Button::new("Undo", Action::Undo(h.id.clone()))) } else { (!h.log.is_empty()).then(|| Button::new("Log", Action::OpenNote(h.log.clone()))) };
        let proof = if h.proof.trim().is_empty() { "no proof".to_owned() } else { clean(&h.proof) };
        rows.item(Item {
            id: format!("handled:{}", h.id),
            glyph: if h.proof.trim().is_empty() { "?" } else { "✓" },
            text: h.text.clone(),
            detail: format!("{proof} · {} ago{}", format_age(h.at_ms, data::now(app)), if check { " · please look at this one" } else { "" }),
            buttons: button.into_iter().collect(),
            busy: data::busy(app, &h.id),
            ..Item::default()
        });
    }
    rows.gap();
    rows.heading("WHO DECIDES?", None, None);
    for (what, who) in [("A repair with a test, easy to undo", "it does it"), ("You must judge the result, inside your goal", "it does it, then you try it"), ("New, money, delete, publish", "it asks you")] {
        rows.item(Item { text: what.into(), right: format!("→ {who}"), ..Item::default() });
    }
    rows.text("These limits are fixed for money, deletion and publishing.", fg(MUTED));
    rows
}

pub fn rows(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let rounds = open(page);
    let list = |w: u16| {
        let mut rows = Rows::new(w);
        for (i, round) in rounds.iter().enumerate() {
            if i > 0 {
                rows.gap();
                rows.rule();
                rows.title(&title(page, round), round_buttons(round));
            }
            notes(app, page, round, &mut rows);
        }
        if !page.build_waits.is_empty() {
            rows.heading("WAITING FOR BUILD PROOF", Some(page.build_waits.len() as u32), None);
            for (id,why) in &page.build_waits {
                rows.item(Item { id:format!("request:{id}"),glyph:"?",text:page.requests.iter().find(|r|r.id==*id).map_or_else(||id.clone(),|r|r.title.clone()),detail:why.clone(),open:Some(Action::GoTasks(id.clone())),..Item::default() });
            }
        }
        if !page.ready.is_empty() {
            rows.gap();
            let n = page.ready_total.max(page.ready.len() as u32);
            let words = if n == 1 { "1 more result is ready, outside a round.".to_owned() } else { format!("{n} more results are ready, outside a round.") };
            rows.links(&words, vec![("open", show(Screen::Needs, ""))]);
        }
        rows
    };
    if width >= NORMAL {
        let right = (width * 2 / 5).clamp(34, 60);
        return columns(list(width - right - 2), handled(app, page, right), 2);
    }
    let mut rows = list(width);
    rows.gap();
    rows.append(handled(app, page, width));
    rows
}

/// The todo of the selected line when it is ready for a verdict.
pub(crate) fn ready_todo(app: &App) -> Option<String> {
    let page = data::current(app)?;
    match app.works.screen {
        Screen::Round => {
            let id = app.works.selected.get(&Screen::Round)?;
            page.rounds.iter().flat_map(|r| &r.notes).find(|n| n.id == *id && n.state == NoteState::Ready).map(|n| n.todo.clone())
        }
        Screen::Needs => {
            let id = needs::selected(app, page);
            let review = page.needs.iter().find(|n| n.id == id && n.kind == canvas_model::works::NeedKind::Review).map(|n| n.todo.clone());
            review.or_else(|| page.ready.iter().chain(&page.quiet).find(|r| format!("ready:{}", r.id) == id).map(|r| r.id.clone()))
        }
        _ => None,
    }
}
