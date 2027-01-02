//! The tiles and frames of groups (`canvas_core::group_cards`): rows of one
//! text size at every zoom, in the grid's cells below the group's title, so a
//! row is where a click finds it. The rows were cut for the group's size on
//! screen; what still does not fit in whole pixels is left out. A group too
//! low for a row says what matters in its title (`GroupCard::badge`).

use canvas_core::group_cards::{CardKind, GroupCard, pad};
use canvas_core::paint;
use ratatui::style::Modifier;

use crate::canvas::{Ctx, rgb};
use crate::scene::{self, Painter};
use crate::text::Spec;
use crate::theme::{self, BG};

/// How long the cards fade in when they appear (ms; only with motion on).
pub const FADE_MS: f32 = 120.0;

/// What stands before a group's name on its title row; returns its right edge.
pub(crate) fn paint_badge(p: &mut Painter, card: &GroupCard, size: f32, (mut x, y): (f32, f32), clip: [f32; 4]) -> f32 {
    for (text, style) in &card.badge {
        x += p.text(scene::CANVAS, Spec::ui(text, size).bold(true), x, y, rgb(style.fg.unwrap_or(paint::TEXT)), clip);
    }
    x
}

/// What a group's own area is filled with (colour, and how solid) while its
/// card is `shown` (0 to 1): a card that covers the boxes' place is that fill.
/// A second one over the first would show nothing more, and costs its area again.
pub(crate) fn group_fill(card: Option<&GroupCard>, tint: ([u8; 3], f32), shown: f32) -> [f32; 4] {
    match card {
        Some(card) if shown > 0.0 && matches!(card.kind, CardKind::Tile | CardKind::Frame) => {
            // The panel over the tint.
            let solid = shown + tint.1 * (1.0 - shown);
            theme::rgba(theme::mix(tint.0, theme::rgb(paint::PANEL, BG), shown / solid), solid)
        }
        _ => theme::rgba(tint.0, tint.1),
    }
}

/// One card over its group, `shown` (0 to 1) of the way faded in.
pub(crate) fn paint(p: &mut Painter, cx: &Ctx, card: &GroupCard, shown: f32) {
    let r = cx.rect(card.rect);
    if !cx.visible(r, 0.0) || shown <= 0.0 {
        return;
    }
    let (cell_w, cell_h) = (cx.grid.cell_w, cx.grid.cell_h);
    let layer = scene::CANVAS;
    let line = (1.5 * cx.dpi).ceil();
    // Inside the outline.
    let (left, right, bottom) = (r[0] + line, r[0] + r[2] - line, r[1] + r[3] - line);
    let solid = matches!(card.kind, CardKind::Tile | CardKind::Frame);
    // (Its area is the group's own: `group_fill`.)
    let fill = if solid { theme::rgb(paint::PANEL, BG) } else { BG };
    // The size in cells that the rows were made for (`App::group_screen`).
    let cells = |len: f32, least: i32| ((len * cx.model.scale).round() as i32).max(least);
    let cols = cells(card.rect.w, 6);
    let clip = [left.max(cx.clip[0]), r[1].max(cx.clip[1]), right.min(cx.clip[2]), bottom.min(cx.clip[3])];
    if clip[0] >= clip[2] || clip[1] >= clip[3] {
        return;
    }
    let from = r[0] + pad(cols) as f32 * cell_w;
    for (i, row) in card.rows.iter().enumerate() {
        let y = r[1] + (1 + i) as f32 * cell_h;
        // (A tile two cells high has its one row on the bottom edge; a lower one has none.)
        // Leave one cell for glyphs that reach beyond their row or column.
        if y + cell_h > r[1] + r[3] + 0.5 || from + cell_w > right || y >= clip[3] + cell_h {
            break;
        }
        if y + 2.0 * cell_h <= clip[1] {
            continue;
        }
        let mut x = from;
        for (text, style) in &row.parts {
            if x >= clip[2] + cell_w {
                break;
            }
            // Session rows indent to the width of the first row's heading.
            if text.as_bytes().iter().all(|&b| b == b' ') {
                x += text.len() as f32 * cell_w;
                continue;
            }
            let bold = style.add_modifier.contains(Modifier::BOLD);
            let color = theme::mix(fill, rgb(style.fg.unwrap_or(paint::TEXT)), shown);
            p.text(layer, Spec::mono(text, cx.grid.font_px).bold(bold), x, y, color, clip);
            x += paint::text_width(text) as f32 * cell_w;
        }
    }
}

#[cfg(test)]
mod tests {
    use canvas_core::group_cards::CardRow;
    use canvas_core::view::{CanvasModel, WRect};
    use ratatui::style::Style;

    use super::*;
    use crate::scene::Scene;
    use crate::text::{Grid, ShapeCache};

    fn card(w: f32, h: f32, texts: &[&str]) -> GroupCard {
        let rows = texts.iter().map(|t| CardRow { parts: vec![("◆ ".into(), Style::default()), (t.to_string(), Style::default())], action: None }).collect();
        GroupCard { group: "g".into(), kind: CardKind::Tile, rect: WRect::new(4.0, 2.0, w, h), rows, badge: Vec::new() }
    }

    /// What a card paints at a scale: its rectangle, and the scene.
    fn painted(card: &GroupCard, scale: f32) -> ([f32; 4], Scene) {
        let mut fonts = crate::text::load();
        let grid = Grid::new(fonts.advance, 1.25);
        let model: CanvasModel = crate::canvas::empty_model(scale);
        let cx = Ctx { model: &model, grid: &grid, clip: [0.0, 0.0, 120.0 * grid.cell_w, 40.0 * grid.cell_h], dpi: grid.scale };
        let (mut scene, mut cache) = (Scene::new(1200, 800, BG), ShapeCache::default());
        paint(&mut Painter { scene: &mut scene, cache: &mut cache, fonts: &mut fonts }, &cx, card, 1.0);
        for text in &scene.layers[scene::CANVAS].texts {
            assert_eq!(cache.buffer(text.key).unwrap().metrics().font_size * text.scale, grid.font_px, "one size at {scale}");
        }
        (cx.rect(card.rect), scene)
    }

    #[test]
    fn factory_frame_skips_blank_runs_and_clipped_rows_but_keeps_the_indent() {
        let mut frame = card(136.0, 200.0, &["one", "two", "three", "four", "five", "six"]);
        frame.kind = CardKind::Frame;
        for row in &mut frame.rows {
            row.parts[0].0 = "          ".into();
        }
        let (r, full) = painted(&frame, 0.5);
        let texts = &full.layers[scene::CANVAS].texts;
        assert_eq!(texts.len(), 6, "only the names need glyphs");
        let cell_w = r[2] / 68.0;
        assert_eq!(texts[0].x, r[0] + (pad(68) + 10) as f32 * cell_w);
        let cell_h = r[3] / 100.0;
        frame.rect.y -= 10.0;
        let (_, cropped) = painted(&frame, 0.5);
        let visible = &cropped.layers[scene::CANVAS].texts;
        assert_eq!(visible.len(), 4, "three visible rows and one for glyph overhang");
        assert_eq!(visible.last().unwrap().y, texts[5].y - 5.0 * cell_h);
    }

    #[test]
    fn rows_keep_one_text_size() {
        // `painted` checks the size of each text.
        for scale in [0.34, 0.28, 0.0625] {
            let (_, scene) = painted(&card(400.0, 200.0, &["3 need you", "Write 2/2"]), scale);
            assert_eq!(scene.layers[scene::CANVAS].texts.len(), 4, "both rows at {scale}");
        }
    }

    #[test]
    fn nothing_leaves_the_tile() {
        let wide = "画".repeat(5_000);
        for step in 0..=8 {
            let scale = 0.0625 + step as f32 * (0.55 - 0.0625) / 8.0;
            let (r, scene) = painted(&card(110.0, 30.0, &[&wide, "b", "c", "d", "e", "f"]), scale);
            let layer = &scene.layers[scene::CANVAS];
            assert!(layer.over.is_empty());
            let inside = |x0: f32, y0: f32, x1: f32, y1: f32| x0 >= r[0] && y0 >= r[1] && x1 <= r[0] + r[2] && y1 <= r[1] + r[3];
            for quad in &layer.under {
                let [x, y, w, h] = quad.rect;
                assert!(inside(x, y, x + w, y + h), "{:?} in {r:?} at {scale}", quad.rect);
            }
            for text in &layer.texts {
                let [x0, y0, x1, y1] = text.clip;
                assert!(inside(x0, y0, x1, y1) && text.y >= r[1] && text.x >= r[0], "{:?} in {r:?} at {scale}", text.clip);
            }
        }
    }

    /// The area of a card is filled one time, with the group's own quad.
    #[test]
    fn a_card_fills_its_group_once() {
        let panel = theme::rgba(theme::rgb(paint::PANEL, BG), 1.0);
        let tint = ([200, 40, 40], 0.045);
        let tile = card(400.0, 200.0, &["3 need you"]);
        assert_eq!(group_fill(Some(&tile), tint, 1.0), panel);
        assert_eq!(group_fill(Some(&tile), tint, 0.0), theme::rgba(tint.0, tint.1), "not faded in yet");
        assert_eq!(group_fill(None, tint, 1.0), theme::rgba(tint.0, tint.1));
        assert_eq!(group_fill(Some(&GroupCard { kind: CardKind::Outline, ..tile.clone() }), tint, 1.0), theme::rgba(tint.0, tint.1), "it holds other groups");
        assert!(painted(&tile, 0.34).1.layers[scene::CANVAS].under.is_empty(), "the card itself paints texts only");
    }

    /// The texts that a frame of `app`'s canvas paints.
    fn canvas_texts(app: &mut canvas_core::app::App) -> Vec<String> {
        let mut fonts = crate::text::load();
        let grid = Grid::new(fonts.advance, 1.25);
        let model = canvas_core::ui_canvas::canvas_model(app, app.layout.canvas);
        let (mut scene, mut cache) = (Scene::new(1200, 800, BG), ShapeCache::default());
        crate::canvas::paint(&mut Painter { scene: &mut scene, cache: &mut cache, fonts: &mut fonts }, &grid, &model, 0, 1.0);
        let text = |key| cache.buffer(key).unwrap().lines.iter().map(|l| l.text().to_owned()).collect::<String>();
        scene.layers.iter().flat_map(|l| &l.texts).map(|t| text(t.key)).collect()
    }

    /// A group as *Group selection* makes it around one box is under two cells high from far: its mark and number are painted all the same.
    #[test]
    fn the_lowest_tile_paints_what_needs_you() {
        use canvas_model::works::{FactoryPage, Fresh, PageSource, WorksPage};
        for scale in [0.0625, 0.1, 0.2, 0.25, 0.28] {
            let mut doc = canvas_core::doc::Doc::default();
            let node = serde_json::json!({ "id": "p", "kind": "session", "name": "p", "x": 2, "y": 2, "reviewed_ms": 1, "cwd": "." });
            doc.nodes.push(serde_json::from_value(node).unwrap());
            let group = doc.group_around(&["p".to_owned()], "Team").unwrap();
            assert_eq!(doc.groups[0].h, 7);
            let ((tx, _sent), (_service, rx), (app_tx, _app_rx)) = (crossbeam_channel::bounded(64), crossbeam_channel::bounded(1), crossbeam_channel::unbounded());
            let conn = canvas_core::conn::Conn::detached(tx, rx);
            let mut app = canvas_core::app::App::new(conn, std::sync::Arc::new(canvas_core::rpc::Offline), canvas_core::sync::Opened::detached(doc), false, ".".into(), app_tx, None);
            app.render_mode = canvas_core::view::RenderMode::Gpu;
            app.layout.canvas = ratatui::layout::Rect::new(0, 0, 120, 40);
            (app.doc.view.x, app.doc.view.y, app.view_scale) = (0, 0, scale);
            let page = FactoryPage { id: "f".into(), group, source: PageSource::Engine, needs_total: 2, fresh: Fresh::Unknown, ..Default::default() };
            app.works.page = Some(WorksPage { sent_ms: 5, factories: vec![page], ..Default::default() });
            let texts = canvas_texts(&mut app);
            assert!(texts.iter().any(|t| t.contains("◆2")) && texts.iter().any(|t| t.contains('?')), "{scale}: {texts:?}");
        }
    }

    #[test]
    fn a_tile_without_room_for_a_row_paints_none() {
        for (w, h) in [(2.0, 1.0), (40.0, 1.0), (1.0, 20.0)] {
            assert!(painted(&card(w, h, &["3 need you"]), 1.0).1.layers[scene::CANVAS].texts.is_empty(), "{w} x {h}");
        }
    }
}
