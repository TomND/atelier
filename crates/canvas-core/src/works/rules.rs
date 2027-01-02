//! Rules & skills: what the factory's agents must follow, and the skills
//! they have. Read here; a rules file is changed in the notebook, or by a
//! line to the factory.

use canvas_model::skills::{SourceKind, at_or_above};
use canvas_model::works::FactoryPage;

use super::overview::NORMAL;
use super::rows::{Item, Rows, columns};
use super::{Action, data, tell};
use crate::app::App;
use crate::paint::{GRAY, MUTED, TEXT, fg};
use crate::paths::format_age;

/// A rule is new for so long.
const NEW_MS: u64 = 24 * 3_600_000;

pub fn head(_app: &App, _page: &FactoryPage, width: u16) -> Rows {
    let mut rows = Rows::new(width);
    rows.title("Rules & skills", vec![tell::rule_button()]);
    rows
}

/// The skills of the factory's group and folder: (name, description, file).
fn skills(app: &App, page: &FactoryPage) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = Vec::new();
    for source in app.skill_sources() {
        let here = match &source.kind {
            SourceKind::Group { id, .. } => id.is_empty() || *id == page.group,
            SourceKind::Project { root } => !page.folder.is_empty() && at_or_above(&page.folder, root),
            _ => false,
        };
        if here {
            for skill in source.skills {
                if !out.iter().any(|(name, ..)| *name == skill.name) {
                    out.push((skill.name, skill.description, skill.path));
                }
            }
        }
    }
    out
}

pub fn rows(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let two = width >= NORMAL;
    let now = data::now(app);
    let left_w = if two { (width - 2) / 2 } else { width };
    let mut left = Rows::new(left_w);
    let note = |path: &str| Action::OpenNote(path.to_owned());
    left.heading("RULES", Some(page.rules.len() as u32), (!page.rules_file.is_empty()).then(|| ("open the file", note(&page.rules_file))));
    if page.rules.is_empty() {
        left.text("No rules are written.", fg(GRAY));
    }
    for (i, rule) in page.rules.iter().enumerate() {
        let path = if rule.path.is_empty() && !rule.enforced { &page.rules_file } else { &rule.path };
        let detail = if rule.enforced { "Service permission · Approved factory file".to_owned() }
            else if !rule.author.is_empty() || page.chat.terminal {
                let author = if rule.author.is_empty() { "Author unknown".into() } else { format!("Declared author: {}",rule.author) };
                let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
                ["Guidance",file,&rule.heading,&author,&rule.written].into_iter().filter(|s|!s.is_empty()).collect::<Vec<_>>().join(" · ")
            } else { rule.heading.clone() };
        left.item(Item {
            id: format!("rule:{i}"),
            text: format!("{}  {}", i + 1, rule.text),
            detail,
            right: match rule.since_ms {
                0 => String::new(),
                at if now.saturating_sub(at) < NEW_MS => format!("new, {} ago", format_age(at, now)),
                at => format!("file updated {} ago", format_age(at, now)),
            },
            open: (!path.is_empty()).then(|| note(path)),
            ..Item::default()
        });
    }
    let mut right = Rows::new(if two { width - left_w - 2 } else { width });
    let skills = skills(app, page);
    right.heading("SKILLS", Some(skills.len() as u32), None);
    if skills.is_empty() {
        right.text(if app.skills.sources.is_none() { "Not listed yet: the Skills view (✦) lists them." } else { "No skills of its own." }, fg(if app.skills.sources.is_none() { MUTED } else { TEXT }));
    }
    for (name, description, path) in skills {
        right.item(Item { id: format!("skill:{name}"), glyph: "✦", text: name, detail: description, open: (!path.is_empty()).then(|| note(&path)), ..Item::default() });
    }
    if two {
        return columns(left, right, 2);
    }
    left.gap();
    left.append(right);
    left
}
