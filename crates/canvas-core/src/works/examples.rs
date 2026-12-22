//! The example factories on the page of a group that is no factory yet: one
//! press and a yes copy one into the folder of the group. Nothing starts
//! before its file is approved.

use canvas_model::works::examples::{EXAMPLES, example};
use canvas_model::works::{FactoryPage, Op, PageSource};

use super::rows::{Button, Rows};
use super::{Action, data, forms};
use crate::app::App;
use crate::paint::{GRAY, fg};

/// The group's folder (`None`: it has none).
fn folder(app: &App, group: &str) -> Option<String> {
    app.doc.groups.iter().find(|one| one.id == group)?.folder.clone().filter(|folder| !folder.is_empty())
}

/// For a group without a factory file, while the page is of now.
pub(super) fn rows(app: &App, page: &FactoryPage, rows: &mut Rows) {
    if page.source != PageSource::Group || !data::is_now(app) || forms::unconnected(app, &page.group).is_some() {
        return;
    }
    if folder(app, &page.group).is_none() {
        rows.text("To start with an example, give the group a folder on the canvas.", fg(GRAY));
    } else {
        rows.text("Or start with an example:", fg(GRAY));
        rows.buttons(EXAMPLES.iter().map(|one| Button::new(one.name, Action::Example { group: page.group.clone(), id: one.id.into() })).collect());
    }
    rows.gap();
}

/// Asks before the files are written, and names each of them.
pub(super) fn ask(app: &mut App, group: String, id: String) {
    let (Some(one), Some(folder)) = (example(&id), folder(app, &group)) else { return };
    let mut lines = vec![one.what.to_owned(), String::new(), format!("These files go into {folder}:")];
    lines.extend(one.files.iter().map(|(path, _)| format!("• {path}")));
    lines.extend([String::new(), "No file that is there is changed. Nothing starts: the page then shows what the factory may run, and asks for your approval.".into()]);
    super::confirm(app, forms::Confirm::new(&format!("Copy the example {}?", one.name), lines, "Copy", Action::Send(Op::Example { group, id })));
}
