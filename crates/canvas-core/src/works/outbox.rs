//! Outbox: what the factory wrote for the person. The same reports as in the
//! inbox, only this factory's: nothing is copied.

use canvas_model::reports_route::Wish;
use canvas_model::works::FactoryPage;

use super::rows::{Button, Item, Rows, clean};
use super::{Action, data};
use crate::app::App;
use crate::paint::{GRAY, TEXT, fg};
use crate::paths::format_age;
use crate::reports_model::Report;

/// Where a filed report belongs.
fn place(report: &Report) -> String {
    let work = &report.work;
    [("goal", &work.goal), ("loop", &work.loop_id), ("round", &work.round)].iter().filter(|(_, id)| !id.is_empty()).map(|(what, id)| format!("{what} {id}")).collect::<Vec<_>>().join(" · ")
}

/// The factory's reports: threads of the inbox whose newest report is its
/// (by its key; what the Keeper writes for it has no group).
pub(super) fn threads(app: &App, page: &FactoryPage) -> Vec<crate::reports::Thread> {
    app.reports.threads().into_iter().filter(|t| t.latest.factory == page.id || t.latest.factory.is_empty() && t.latest.group == page.group).collect()
}

pub fn head(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let unread: Vec<String> = threads(app, page).into_iter().filter(|t| t.unread > 0).flat_map(|t| t.ids).collect();
    let mut rows = Rows::new(width);
    rows.title("Outbox", if unread.is_empty() { Vec::new() } else { vec![Button::new("Mark all read", Action::MarkRead(unread))] });
    rows
}

pub(crate) fn line(app: &App, report: &Report, count: usize, unread: bool) -> Item {
    let mut right = format!("{} ago", format_age(report.stored_ms, data::now(app)));
    if count > 1 {
        right = format!("×{count}, last {right}");
    }
    Item {
        id: report.id.clone(),
        glyph: if unread { "●" } else { "○" },
        text: report.title.clone(),
        right: format!("{right}{}", if unread { " · new" } else { "" }),
        detail: if clean(&report.preview) == clean(&report.title) { String::new() } else { report.preview.clone() },
        open: Some(Action::OpenReport(report.id.clone())),
        buttons: data::current(app).filter(|p| p.feedback_enabled).map(|p| super::feedback::buttons(p, super::feedback::report(report))).unwrap_or_default(),
        ..Item::default()
    }
}

pub fn rows(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let mut rows = Rows::new(width);
    let threads = threads(app, page);
    let unread = threads.iter().filter(|t| t.unread > 0).count();
    rows.heading("IN YOUR INBOX", app.reports.inbox.as_ref().map(|_| threads.len() as u32), None);
    if app.reports.inbox.is_none() {
        rows.text("The inbox has not come yet.", fg(GRAY));
    } else if threads.is_empty() {
        rows.text("nothing", fg(GRAY));
    } else {
        rows.text(&format!("{unread} not read"), fg(TEXT));
    }
    for t in &threads {
        rows.item(line(app, &t.latest, t.ids.len(), t.unread > 0));
    }
    // Everything else it wrote: with its goal or loop, and here.
    let filed = app.reports.filed(&page.id);
    if !filed.is_empty() {
        rows.gap();
        rows.heading("FILED WITH ITS WORK", Some(filed.len() as u32), None);
        rows.text("Not in your inbox: nobody asked for these.", fg(GRAY));
        for t in &filed {
            let mut item = line(app, &t.latest, t.ids.len(), false);
            item.detail = place(&t.latest);
            rows.item(item);
        }
    }
    let archived = app.reports.archived(&page.id);
    if !archived.is_empty() {
        rows.gap();
        rows.heading("NOT READ FOR 7 DAYS", Some(archived.len() as u32), None);
        for t in &archived {
            rows.item(line(app, &t.latest, t.ids.len(), false));
        }
    }
    let wishes: Vec<(String, Wish)> = app.reports.inbox.iter().flat_map(|i| &i.rules).filter_map(|(key, wish)| key.strip_prefix(&format!("{}/", page.id)).map(|k| (k.to_owned(), *wish))).collect();
    if !wishes.is_empty() {
        rows.gap();
        rows.heading("YOUR RULES FOR REPORTS", Some(wishes.len() as u32), None);
        for (key, wish) in wishes {
            let words = if wish == Wish::Always { "always shown" } else { "less of this" };
            rows.text(&format!("{}: {words}", key.replacen(':', " ", 1)), fg(TEXT));
        }
    }
    rows
}
