//! The pages of HTML tiles, and of tiles with pictures: read in the
//! background, made safe (`report_html::safe_document`: no script, no
//! network), shown as text in cells and, in the window (GPU), as one web view
//! over the selected tile. The web view lies inside the tile's frame, never
//! over the page's own parts, and goes when a dialog opens.

use std::sync::Arc;

use canvas_model::works::{FactoryPage, Picture, TileBody, TileView, tiles};
use ratatui::layout::Rect;

use super::{Screen, data};
use crate::app::{App, AppEvent};
use crate::richtext::Block;
use crate::view::{HtmlOrigin, HtmlPane, HtmlSource, RenderMode};

/// Rows of a page inside a tile's frame.
pub(super) const ROWS: usize = 14;
/// Blocks of a page laid out as text (a tile shows 12 lines).
const BLOCKS: usize = 40;
/// Pictures of one tile, and their size in all.
const PICTURES: usize = 6;
const PICTURE_BYTES: u64 = 2 << 20;

/// A tile's page as it was read.
#[derive(Clone, Debug, Default)]
pub struct Document {
    /// Of which file ([`TileView::rev`]).
    pub rev: String,
    /// On its way.
    pub loading: bool,
    pub text: Vec<Block>,
    /// The safe page; a tile with pictures gets one too.
    pub page: Arc<String>,
    pub error: String,
}

/// The key of a tile's document.
fn key(page: &FactoryPage, tile: &TileView) -> String {
    format!("{}/{}", page.id, tile.id)
}

pub(super) fn document<'a>(app: &'a App, page: &FactoryPage, tile: &TileView) -> Option<&'a Document> {
    // Of the file as it is now: an older one is not shown for it.
    app.works.documents.get(&key(page, tile)).filter(|d| d.rev == tile.rev)
}

/// The tile can have a web view.
fn has_page(tile: &TileView) -> bool {
    tile.error.is_empty() && matches!(&tile.body, TileBody::Page | TileBody::Pictures { .. })
}

/// This window can show web pages now.
pub(super) fn web(app: &App) -> bool {
    app.render_mode == RenderMode::Gpu && !matches!(app.reports.web, crate::reports::WebState::Failed(_))
}

/// After the page was drawn: reads what is new of the tiles on screen, and
/// publishes the web view of the selected one when all of it is on screen.
pub(super) fn after(app: &mut App, area: Rect) {
    if app.works.screen != Screen::Overview {
        return;
    }
    let Some(page) = data::current(app).cloned() else { return };
    let top = app.works.scroll.get(&Screen::Overview).copied().unwrap_or(0);
    let bottom = top + area.height as usize;
    let web = web(app);
    let selected = app.works.selected.get(&Screen::Overview).cloned().unwrap_or_default();
    for place in app.works.drawn.places.clone() {
        let Some(tile) = place.id.strip_prefix("tile:").and_then(|id| page.tiles.iter().find(|t| t.id == id)).filter(|t| has_page(t)) else { continue };
        if place.bottom <= top || place.top >= bottom || (!web && tile.body != TileBody::Page) {
            continue;
        }
        load(app, &page, tile);
        // An old page of the factory is shown as text, dimmed like the rest.
        if !web || place.id != selected || !app.modals.is_empty() || data::off(app, &page).is_some() {
            continue;
        }
        let Some(document) = document(app, &page, tile).filter(|d| d.error.is_empty() && !d.page.is_empty()) else { continue };
        let inner = place.top + 1..place.top + 1 + ROWS;
        if inner.start < top || inner.end > bottom || inner.end >= place.bottom || place.w < 20 {
            continue;
        }
        let rect = Rect::new(area.x + place.x + 3, area.y + (inner.start - top) as u16, place.w - 6, ROWS as u16);
        let pane = HtmlPane { rect, id: format!("works/{}/{}", key(&page, tile), document.rev), source: HtmlSource::Document(document.page.clone()), origin: HtmlOrigin::Tile };
        app.layout.html_pane = Some(pane);
    }
}

/// Reads a tile's file unless it is here already.
fn load(app: &mut App, page: &FactoryPage, tile: &TileView) {
    let id = key(page, tile);
    if app.works.documents.get(&id).is_some_and(|d| d.rev == tile.rev) {
        return;
    }
    // Nothing of the old page stays: it would stand there as the new one.
    app.works.documents.insert(id.clone(), Document { rev: tile.rev.clone(), loading: true, ..Document::default() });
    let (rev, path, body) = (tile.rev.clone(), tile.path.clone(), tile.body.clone());
    app.in_background(
        move |backend| match body {
            TileBody::Pictures { items } => Ok(gallery(&items, |path, max| backend.read_bytes(path, max).ok())),
            _ => backend.read_bytes(&path, tiles::MAX_TILE_BYTES).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
        },
        move |read| {
            AppEvent::Run(Box::new(move |app: &mut App| {
                // A newer file is on its way already.
                let Some(document) = app.works.documents.get_mut(&id).filter(|d| d.rev == rev) else { return };
                document.loading = false;
                match read {
                    Ok(html) => {
                        document.error = String::new();
                        document.text = crate::richtext::html(&html).into_iter().take(BLOCKS).collect();
                        document.page = Arc::new(canvas_model::report_html::safe_document(&html));
                    }
                    Err(error) => document.error = format!("The page cannot be read: {error:#}"),
                }
                app.needs_draw = true;
            }))
        },
    );
}

/// A small page of a tile's pictures, with the pictures in it.
fn gallery(items: &[Picture], read: impl Fn(&str, u64) -> Option<Vec<u8>>) -> String {
    use base64::Engine;
    let escape = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let mut left = PICTURE_BYTES;
    let mut out = String::from("<div style=\"display:flex;flex-wrap:wrap;gap:12px\">");
    for item in items.iter().take(PICTURES) {
        let kind = match item.path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase().as_str() {
            "png" => "png",
            "jpg" | "jpeg" => "jpeg",
            "gif" => "gif",
            "webp" => "webp",
            _ => "",
        };
        out.push_str("<figure style=\"margin:0;max-width:48%\">");
        if !item.path.is_empty() {
            match (!kind.is_empty()).then(|| read(&item.path, left)).flatten() {
                Some(bytes) if bytes.len() as u64 <= left => {
                    left -= bytes.len() as u64;
                    out.push_str(&format!("<img style=\"max-width:100%\" alt=\"{}\" src=\"data:image/{kind};base64,{}\">", escape(&item.title), base64::engine::general_purpose::STANDARD.encode(bytes)));
                }
                _ => out.push_str("<p>? This picture cannot be shown.</p>"),
            }
        }
        out.push_str(&format!("<figcaption><b>{}</b> {}</figcaption></figure>", escape(&item.title), escape(&item.text)));
    }
    if items.len() > PICTURES {
        out.push_str(&format!("<p>and {} more</p>", items.len() - PICTURES));
    }
    out.push_str("</div>");
    out
}

/// Forgets the pages of tiles that are gone.
pub(super) fn forget(app: &mut App) {
    let keep: Vec<String> = app.works.page.iter().flat_map(|p| &p.factories).flat_map(|f| f.tiles.iter().map(|t| key(f, t))).collect();
    app.works.documents.retain(|id, _| keep.contains(id));
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use canvas_model::rpc::{Backend, Request, Response};
    use canvas_model::works::TileKind;
    use ratatui::buffer::Buffer;

    use super::super::tests::{receive, shown};
    use super::super::*;
    use super::*;
    use crate::reports::ReportAction;

    const PAGE: &str = "<h1>Release notes</h1><script>steal()</script><p onclick=\"x()\">Version 2 is in test.</p><img src=\"https://example.com/a.png\"><form action=\"/x\"><input></form><a href=\"https://example.com/pr/1\">PR</a>";

    /// A service machine with one file; it counts how often it is read.
    struct Disk(Mutex<(String, usize)>);

    impl Backend for Disk {
        fn call(&self, request: Request) -> anyhow::Result<Response> {
            let Request::ReadBytes { path, .. } = request else { return Ok(Response::Error("unexpected".into())) };
            assert_eq!(path, "notes.html");
            let mut disk = self.0.lock().unwrap();
            disk.1 += 1;
            Ok(Response::Bytes(disk.0.clone().into_bytes()))
        }
    }

    struct Fixture {
        app: App,
        disk: Arc<Disk>,
        events: crossbeam_channel::Receiver<AppEvent>,
    }

    fn with_tile(rev: &str) -> FactoryPage {
        let tile = TileView { id: "notes".into(), title: "Release notes".into(), kind: TileKind::Html, source: "notes.html".into(), path: "notes.html".into(), rev: rev.into(), body: TileBody::Page, ..Default::default() };
        FactoryPage { tiles: vec![tile], ..demo::nothing_to_do() }
    }

    fn fixture() -> Fixture {
        let (mut app, _sent) = shown(vec![with_tile("1")]);
        let disk = Arc::new(Disk(Mutex::new((PAGE.into(), 0))));
        let (tx, events) = crossbeam_channel::unbounded();
        app.backend = disk.clone();
        app.app_tx = tx;
        app.render_mode = RenderMode::Gpu;
        app.works.working = true;
        app.works.selected.insert(Screen::Overview, "tile:notes".into());
        Fixture { app, disk, events }
    }

    impl Fixture {
        fn frame(&mut self, width: u16, height: u16) -> String {
            let area = Rect::new(0, 0, width, height);
            let mut buf = Buffer::empty(area);
            crate::ui::render(&mut self.app, &mut buf, area, None);
            (0..height).map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n").collect()
        }

        fn read(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.app.works.documents.values().any(|d| d.loading) {
                assert!(Instant::now() < deadline, "the page was not read");
                if let Ok(event) = self.events.recv_timeout(Duration::from_millis(20)) {
                    self.app.on_app_event(event);
                }
            }
        }
    }

    #[test]
    fn the_page_is_the_safe_document() {
        let mut f = fixture();
        f.frame(120, 60);
        f.read();
        f.frame(120, 60);
        let pane = f.app.layout.html_pane.clone().expect("a pane");
        assert!(pane.id.starts_with("works/") && pane.id.ends_with("/notes/1"), "{}", pane.id);
        let HtmlSource::Document(html) = &pane.source else { panic!("a document") };
        assert!(html.contains("script-src 'none'") && html.contains("Version 2 is in test."), "{html}");
        for bad in ["steal()", "onclick", "example.com/a.png", "<form"] {
            assert!(!html.contains(bad), "{bad}");
        }
    }

    #[test]
    fn the_pane_stays_inside_the_tile() {
        let mut f = fixture();
        f.frame(120, 30);
        f.read();
        let mut seen = 0;
        for scroll in 0..60 {
            f.app.works.scroll.insert(Screen::Overview, scroll);
            f.frame(120, 30);
            let Some(pane) = f.app.layout.html_pane.clone() else { continue };
            seen += 1;
            let top = f.app.works.scroll[&Screen::Overview];
            let place = f.app.works.drawn.places.iter().find(|p| p.id == "tile:notes").cloned().unwrap();
            let main = f.app.layout.canvas;
            let (first, last) = (main.y as usize + place.top - top.min(place.top), main.y as usize + place.bottom - top);
            assert!(pane.rect.y as usize > first && (pane.rect.bottom() as usize) < last, "{:?} in {first}..{last}", pane.rect);
            assert!(pane.rect.bottom() + 2 <= main.bottom(), "never over the last two rows");
            assert!(pane.rect.x > main.x && pane.rect.right() < main.right());
        }
        assert!(seen > 0, "it is on screen somewhere");
    }

    #[test]
    fn a_dialog_hides_the_pane() {
        let mut f = fixture();
        f.frame(120, 60);
        f.read();
        f.app.modals.push(Modal::Works(Box::new(Dialog::Info { title: "x".into(), lines: vec![], top: 0 })));
        f.frame(120, 60);
        assert_eq!(f.app.layout.html_pane, None);
        f.app.modals.clear();
        f.app.reports.web = crate::reports::WebState::Failed("no web view".into());
        assert!(f.frame(120, 60).contains("Version 2 is in test."), "the text instead");
        assert_eq!(f.app.layout.html_pane, None);
    }

    #[test]
    fn the_terminal_shows_the_text() {
        let mut f = fixture();
        f.app.render_mode = RenderMode::Cells;
        f.frame(120, 60);
        f.read();
        let text = f.frame(120, 60);
        assert!(text.contains("Version 2 is in test.") && !text.contains("steal"), "{text}");
        assert_eq!(f.app.layout.html_pane, None);
    }

    #[test]
    fn new_data_makes_a_new_page() {
        let mut f = fixture();
        for _ in 0..10 {
            f.frame(120, 60);
        }
        f.read();
        for _ in 0..10 {
            f.frame(120, 60);
        }
        assert_eq!(f.disk.0.lock().unwrap().1, 1, "one read for one version");
        f.disk.0.lock().unwrap().0 = "<p>Version 3</p>".into();
        receive(&mut f.app, demo::of(vec![with_tile("2")]));
        f.frame(120, 60);
        f.read();
        f.frame(120, 60);
        assert_eq!(f.disk.0.lock().unwrap().1, 2);
        let pane = f.app.layout.html_pane.clone().unwrap();
        assert!(pane.id.ends_with("/2") && matches!(&pane.source, HtmlSource::Document(d) if d.contains("Version 3")));
    }

    #[test]
    fn the_old_page_never_stands_for_the_new_one() {
        let mut f = fixture();
        f.frame(120, 60);
        f.read();
        f.frame(120, 60);
        assert!(f.app.layout.html_pane.is_some());
        f.disk.0.lock().unwrap().0 = "<p>Version 3</p>".into();
        receive(&mut f.app, demo::of(vec![with_tile("2")]));
        // The answer of the disk is not taken yet.
        let text = f.frame(120, 60);
        assert_eq!(f.app.layout.html_pane, None);
        assert!(!text.contains("Version 2 is in test."), "{text}");
        f.read();
        f.frame(120, 60);
        assert!(f.app.layout.html_pane.is_some());
    }

    #[test]
    fn links_ask_first() {
        let mut f = fixture();
        f.frame(120, 60);
        f.read();
        f.frame(120, 60);
        let action = f.app.layout.html_pane.clone().unwrap().link("https://example.com/pr/1".into());
        assert_eq!(action, ReportAction::TileLink("https://example.com/pr/1".into()));
        f.app.report_action(action);
        assert!(matches!(f.app.modals.last(), Some(Modal::Confirm(c)) if c.title == "Open this link from a tile?"));
    }

    #[test]
    fn a_gallery_has_its_pictures_in_it() {
        let picture = |path: &str| Picture { path: path.into(), title: "A <b>".into(), text: "new".into() };
        let html = gallery(&[picture("a.png"), picture("b.exe"), picture("")], |path, _| (path == "a.png").then(|| vec![1, 2, 3]));
        assert!(html.contains("data:image/png;base64,AQID") && html.contains("A &lt;b&gt;"), "{html}");
        assert_eq!(html.matches("cannot be shown").count(), 1);
        let many = gallery(&vec![picture("a.png"); 9], |_, _| Some(vec![0; 1 << 20]));
        assert_eq!((many.matches("<img").count(), many.matches("cannot be shown").count(), many.contains("and 3 more")), (2, 4, true));
    }
}
