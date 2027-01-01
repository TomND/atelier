//! `atelier factory preview`: the page of a factory's file as text, as the
//! window would draw it. It needs no service and starts nothing.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use canvas_model::works::{Msg, WorksPage};

use crate::client::app::App;
use crate::client::protocol::ServiceMsg;
use crate::client::spaces::Space;
use crate::client::works::{self, Screen};

pub fn run(home: &Path, dir: Option<&str>, screen: Option<&str>, working: bool, size: Option<&str>, format: Option<&str>) -> Result<()> {
    let folder = canvas_agents::works_check::folder(home, dir)?;
    let page = canvas_agents::works_check::page_of(&folder, crate::paths::now_ms())?;
    let width = parse_size(size.unwrap_or("120x40"))?;
    let app = preview(page, parse_screen(screen)?, working);
    match format.unwrap_or("text") {
        "html" => println!("{}", works::preview_html(&app)),
        "text" => println!("{}", text(&app, width).join("\n")),
        _ => bail!("--format text or html"),
    }
    Ok(())
}

/// The columns of `120x40` (the text has every row, so the rows only have to
/// be a number).
fn parse_size(size: &str) -> Result<u16> {
    let (w, h) = size.split_once('x').and_then(|(w, h)| Some((w.parse::<u16>().ok()?, h.parse::<u16>().ok()?))).with_context(|| format!("--size {size}: give columns and rows, for example 120x40"))?;
    if !(40..=400).contains(&w) || h == 0 {
        bail!("--size {size}: 40 to 400 columns");
    }
    Ok(w)
}

fn parse_screen(name: Option<&str>) -> Result<Screen> {
    let Some(name) = name else { return Ok(Screen::Overview) };
    let key = |s: &Screen| format!("{s:?}").to_lowercase();
    Screen::ALL.into_iter().find(|s| key(s) == name.trim().to_lowercase()).with_context(|| format!("--screen {name}: one of {}", Screen::ALL.iter().map(key).collect::<Vec<_>>().join(", ")))
}

/// The page's lines on a screen of `width` columns (the sidebar takes its part).
fn preview(page: WorksPage, screen: Screen, working: bool) -> App {
    let now = page.sent_ms;
    let (tx, _rx) = crossbeam_channel::unbounded();
    let (_service, service_rx) = crossbeam_channel::bounded(1);
    let (app_tx, _app_rx) = crossbeam_channel::unbounded();
    let conn = crate::client::conn::Conn::detached(tx, service_rx);
    let mut app = App::new(conn, Arc::new(crate::client::rpc::Offline), crate::client::sync::Opened::detached(Default::default()), false, String::new(), app_tx, None);
    app.on_service(ServiceMsg::Works { json: serde_json::to_string(&Msg::Page(page)).unwrap_or_default() });
    app.works.freeze(now);
    app.switch_space(Space::Works);
    app.works.screen = screen;
    app.works.working = working;
    app
}

fn text(app: &App, width: u16) -> Vec<String> {
    let side: u16 = if width < 100 { 24 } else { 34 };
    let mut lines = vec!["Preview: no live data".to_owned(), String::new()];
    lines.extend(works::text(app, width - side.min(width / 2)));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workflow_panel_uses_the_same_data_in_html_and_text() {
        let dir = std::env::temp_dir().join(format!("atelier-layout-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".canvas")).unwrap();
        std::fs::write(dir.join(".canvas/factory.yaml"), "name: Weekly digest\npage:\n  version: 1\n  theme: theme.css\n  labels: {runs: Writing}\n  working: [summary, runs]\n  panels: [{id: summary, title: Summary, template: card.html}]\n").unwrap();
        std::fs::write(dir.join("card.html"), "<p>Title: <strong>{{name}}</strong></p>").unwrap();
        std::fs::write(dir.join("theme.css"), ":root { --accent: #92baff; }").unwrap();
        let load = || preview(canvas_agents::works_check::page_of(&dir, 1000).unwrap(), Screen::Overview, true);
        let app = load();
        let html = works::preview_html(&app);
        assert!(html.contains("#92baff") && html.contains("<strong>Weekly digest</strong>"), "{html}");
        let plain = text(&app, 120).join("\n");
        for view in [&plain, &html] {
            assert!(view.contains("NEEDS YOU") && view.find("Summary").unwrap() < view.find("Writing").unwrap());
        }
        std::fs::write(dir.join("card.html"), "<script>bad()</script>").unwrap();
        let html = works::preview_html(&load());
        assert!(!html.contains("bad()") && html.contains("NEEDS YOU") && html.contains("unsupported"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn preview_shows_a_tile() {
        let dir = std::env::temp_dir().join(format!("atelier-preview-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".canvas")).unwrap();
        std::fs::write(dir.join(".canvas/factory.yaml"), "name: Weekly digest\ntiles:\n  - { type: graph, title: Links checked, data: links.csv, view: working }\n").unwrap();
        std::fs::write(dir.join("links.csv"), "day,links\n1,4\n2,417\n").unwrap();
        let page = canvas_agents::works_check::page_of(&dir, 1_798_000_000_000).unwrap();
        let app = preview(page, Screen::Overview, true);
        let html = works::preview_html(&app);
        assert!(html.contains("Links checked") && html.contains("<svg") && html.contains("417") && !html.contains("href="));
        for width in [120u16, 80] {
            let lines = text(&app, width);
            let all = lines.join("\n");
            assert!(lines[0] == "Preview: no live data" && all.contains("Links checked") && all.contains("417"), "{all}");
            assert!(lines.iter().all(|l| crate::client::paint::text_width(l) <= usize::from(width)));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sizes_and_screens_are_checked() {
        assert_eq!(parse_size("80x25").unwrap(), 80);
        assert!(parse_size("wide").is_err() && parse_size("2x2").is_err());
        assert_eq!(parse_screen(Some("Loops")).unwrap(), Screen::Loops);
        assert!(parse_screen(Some("x")).unwrap_err().to_string().contains("overview"));
    }
}
