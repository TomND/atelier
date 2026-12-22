//! The tiles and frames of groups (`canvas_core::group_cards`): rows of one
//! text size at every zoom, in the grid's cells below the group's title, so a
//! row is where a click finds it. The rows were cut for the group's size on
//! screen; what still does not fit in whole pixels is left out.

use canvas_core::group_cards::{CardKind, GroupCard, pad};
use canvas_core::paint;
use ratatui::style::Modifier;

use crate::canvas::{Ctx, rgb};
use crate::quads::Quad;
use crate::scene::{self, Painter};
use crate::text::Spec;
use crate::theme::{self, BG};

/// How long the cards fade in when they appear (ms; only with motion on).
pub const FADE_MS: f32 = 120.0;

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
    let top = r[1] + cell_h;
    let fill = if solid { theme::rgb(paint::PANEL, BG) } else { BG };
    if solid && right > left && bottom > top {
        p.under(layer, Quad::rounded(left, top, right - left, bottom - top, 3.0 * cx.dpi, theme::rgba(fill, shown), [0.0; 4], 0.0, cx.clip));
    }
    // The size in cells that the rows were made for (`App::group_screen`).
    let cells = |len: f32, least: i32| ((len * cx.model.scale).round() as i32).max(least);
    let (cols, rows) = (cells(card.rect.w, 6), cells(card.rect.h, 2));
    let clip = [left.max(cx.clip[0]), r[1].max(cx.clip[1]), right.min(cx.clip[2]), bottom.min(cx.clip[3])];
    if clip[0] >= clip[2] || clip[1] >= clip[3] {
        return;
    }
    let from = r[0] + pad(cols) as f32 * cell_w;
    for (i, row) in card.rows.iter().enumerate() {
        let y = r[1] + (card.first_row(rows) + i as i32) as f32 * cell_h;
        // (A tile two cells high has its one row on the bottom edge.)
        if y + cell_h > r[1] + r[3] + 0.5 || from + cell_w > right {
            break;
        }
        let mut x = from;
        for (text, style) in &row.parts {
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
        GroupCard { group: "g".into(), kind: CardKind::Tile, rect: WRect::new(4.0, 2.0, w, h), rows }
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

    #[test]
    fn a_tile_without_room_for_a_row_paints_none() {
        for (w, h) in [(2.0, 1.0), (40.0, 1.0), (1.0, 20.0)] {
            assert!(painted(&card(w, h, &["3 need you"]), 1.0).1.layers[scene::CANVAS].texts.is_empty(), "{w} x {h}");
        }
    }
}
