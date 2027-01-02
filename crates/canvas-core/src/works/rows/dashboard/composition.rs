//! Fixed destinations and bounded, service-backed sections shared by reading pages.
use super::{Action, FactoryPage, Screen, Writer, clean, data, escape, overview};
use std::fmt::Write;
use serde_json::json;

#[test]
fn separate_tiles_do_not_swallow_sections_or_hide_needs() {
    use crate::works::{demo, tests::shown};
    let mut page = demo::paint_app();
    page.tiles = ["first","second"].map(|id| canvas_model::works::TileView { id:id.into(),title:id.into(),body:canvas_model::works::TileBody::Page,..Default::default() }).into();
    page.layout = page.layout.compose(r#"{"version":1,"pages":{"working":["tile:first","runs","tile:second","needs"]}}"#).unwrap();
    let (mut app,_) = shown(vec![page]);
    app.works.working = true;
    let frame = super::render(&app,Some("test"));
    let at = |s:&str| frame.body.find(s).unwrap();
    assert!(at("NEEDS YOU") < at("<h3>first") && at("<h3>first") < at("RUNNING NOW") && at("RUNNING NOW") < at("<h3>second"));
    assert_eq!(frame.body.matches("Open in its frame").count(),2);
}

#[test]
fn a_custom_composition_keeps_safety_and_routes_to_the_same_items() {
    use crate::works::{demo, tests::shown};
    let mut page = demo::paint_app();
    page.chat.terminal = true;
    page.layout = page.layout.compose(r#"{"version":1,"pages":{"overview":["round","goals"],"health":["requests"]},"labels":{"round":"Try <this>"},"views":[{"id":"edition","title":"Edition","sections":["round","ready"]}]}"#).unwrap();
    let (mut app, _) = shown(vec![page]);
    let frame = super::render(&app, Some("test"));
    assert!(frame.body.contains("Try &lt;this&gt;") && frame.body.contains("The brush size") && !frame.body.contains("<this>"));
    assert!(frame.actions.contains(&Action::CustomView("edition".into())));
    assert!(frame.actions.iter().any(|a| matches!(a,Action::Discuss { context,.. } if context.contains("round"))));
    app.works.screen = Screen::Health;
    let health = super::render(&app,Some("test"));
    assert!(health.body.contains("WENT WRONG") && health.actions.contains(&Action::StopNow(false)));
    assert!(health.body.contains("Latest input") && health.body.contains("Latest output"));
}

impl Writer<'_> {
    pub(super) fn composition(&mut self, page:&FactoryPage, surface:&str) {
        let start = self.frame.body.len();
        let layout = &page.layout;
        let current = data::off(self.app,page).is_none();
        let home = surface == "overview";
        let working = surface == "working";
        let reader = !self.app.works.reading.is_empty();
        if !reader && !page.gaps.is_empty() && !home {
            for gap in page.gaps.iter().take(3) { let _ = write!(self.frame.body,"<div class='attention'>? {}</div>",escape(&clean(gap))); }
        }
        if !home && !reader && page.chat.terminal {
            let mut d = json!({"health": self.frame.actions.len()});
            self.link(&overview::show(Screen::Health,""));
            self.glance(page,&mut d);
            self.frame.body.push_str("<div class='catch-up'>");
            for (key, label, empty) in [("nowWork","Now","Live state unknown"),("latestInput","Latest input","No input yet"),("latestOutput","Latest output","No output yet"),("healthLine","Health","Health unknown")] {
                let row = &d[key];
                let title = escape(&clean(row["title"].as_str().unwrap_or(empty)));
                let _ = write!(self.frame.body,"<div><small>{label}</small>");
                if current && let Some(index) = row["link"].as_u64() {
                    let _ = write!(self.frame.body,"<a class='subject' href='{}{}/{index}' title='{}'>{title}</a>",super::URL,self.token.unwrap_or_default(),title.replace('\'',"&#39;"));
                } else { let _ = write!(self.frame.body,"<span title='{}'>{title}</span>",title.replace('\'',"&#39;")); }
                if current && let Some(index) = row["lead"].as_u64() {
                    let _ = write!(self.frame.body,"<a href='{}{}/{index}' aria-label='Talk about {label}' title='Talk about {label}'>&gt;_</a>",super::URL,self.token.unwrap_or_default());
                }
                self.frame.body.push_str("</div>");
            }
            self.frame.body.push_str("</div>");
        }
        if !working && !layout.views.is_empty() && layout.version == 1 && current {
            self.frame.body.push_str("<nav class='workflow'>Views");
            for view in layout.views.iter().take(8) {
                let href = self.link(&Action::CustomView(view.id.clone()));
                let _ = write!(self.frame.body,"<a{href}>{}</a>",escape(&clean(&view.title)));
            }
            self.frame.body.push_str("</nav>");
        }
        if current && !working && !home && layout.version == 1 && let Some(keys) = layout.pages.get(surface) {
            self.frame.body.push_str("<div class='workflow-cards'>");
            for key in keys.iter().take(16) {
                self.component(page,key);
            }
            self.frame.body.push_str("</div>");
        }
        self.end_part(start);
    }

    pub(super) fn component(&mut self, page:&FactoryPage, key:&str) {
        let limit = page.layout.limit(key);
        if key == "outbox" || key == "outputs" {
            let title = page.layout.labels.get(key).map_or("Reports",String::as_str);
            let href = self.link(&overview::show(Screen::Outbox,""));
            let _ = write!(self.frame.body,"<article><h3><a{href}>{}</a></h3>",escape(&clean(title)));
            let threads = crate::works::outbox::threads(self.app,page);
            if threads.is_empty() { self.frame.body.push_str(if self.app.reports.inbox.is_none() { "Waiting for the inbox." } else { "No reports yet." }); }
            for thread in threads.iter().take(limit) {
                let report = &thread.latest;
                let href = self.link(&Action::Reading(format!("report:{}",report.id)));
                let _ = write!(self.frame.body,"<div><a{href}>{}</a></div>",escape(&clean(&report.title)));
            }
            self.frame.body.push_str("</article>");
            return;
        }
        if key == "tiles" || key.starts_with("tile:") {
            let id = key.strip_prefix("tile:");
            let mut found = false;
            for tile in page.tiles.iter().filter(|t|id.is_none_or(|id|id==t.id)).take(limit) {
                let rows = crate::works::tiles::draw_tile(self.app,page,tile,84);
                if let Some(p) = rows.places.first() { self.tile(&rows,p); found = true; }
            }
            if !found { self.frame.body.push_str("<article>? Tile data unavailable.</article>"); }
            return;
        }
        if let Some(panel) = page.layout.panels.iter().find(|p| p.id == key) {
            let body = if panel.error.is_empty() { canvas_model::works::layout::panel_body(&panel.content,page,true).unwrap_or_else(|e|escape(&e)) } else { escape(&panel.error) };
            let _ = write!(self.frame.body,"<article><small>From this factory</small><h3>{}</h3>{body}</article>",escape(&panel.title));
            return;
        }
        let Some((title,screen,items)) = crate::works::overview::component(page,key,limit) else { return };
        let href = self.link(&overview::show(screen,""));
        let _ = write!(self.frame.body,"<article><h3><a{href}>{}</a></h3>",escape(&title));
        if items.is_empty() { self.frame.body.push_str("<span class='muted'>No items reported.</span>"); }
        for (id,text) in items {
            let href = if id.starts_with("request:") { self.link(&Action::Reading(id.clone())) } else { self.link(&overview::show(screen,&id)) };
            let _ = write!(self.frame.body,"<div><a{href}>{}</a>",escape(&clean(&text)));
            if page.chat.terminal {
                let href = self.link(&Action::Discuss {context:format!("{key} · {id} · {}",clean(&text)),new:false});
                let _ = write!(self.frame.body,"<a class='discuss'{href} aria-label='Talk about this'>&gt;_</a>");
            }
            self.frame.body.push_str("</div>");
        }
        self.frame.body.push_str("</article>");
    }
}
