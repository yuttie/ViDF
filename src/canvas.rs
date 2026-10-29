//! The canvas: a space of its own beside the pages, without edges, where
//! parts of pages, text and drawings go anywhere, as on the pages of a
//! notebook. Other viewers never show it.
//!
//! A canvas unit is a point of a page clipped at its own size, and y
//! grows down, as on pages.

use crate::annot::{ui_width, CHAR_WIDTH, LINE_HEIGHT};
use crate::geom::{Rect, Vec2};

/// The size of text written on the canvas, in canvas units.
pub const TEXT_SIZE: f32 = 12.0;

/// A cell of the grid the cursor moves on: a letter of text wide and a
/// line high, from the origin.
pub const CELL: Vec2 = Vec2::new(CHAR_WIDTH * TEXT_SIZE, LINE_HEIGHT * TEXT_SIZE);

/// What is put on the canvas, drawn in order, each over those before.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// Text in lines as written, its top-left corner at `at`.
    Text { at: Vec2, text: String, size: f32, color: [f32; 3] },
}

impl Item {
    /// What it covers.
    pub fn bounds(&self) -> Rect {
        match self {
            Item::Text { at, text, size, .. } => text_rect(*at, text, *size),
        }
    }

    /// Whether some of it is in `r`.
    pub fn touches(&self, r: Rect) -> bool {
        let b = self.bounds();
        b.max.cmpge(r.min).all() && b.min.cmple(r.max).all()
    }

    /// It moved by `by`.
    pub fn moved(&self, by: Vec2) -> Item {
        match self.clone() {
            Item::Text { at, text, size, color } => Item::Text { at: at + by, text, size, color },
        }
    }

    /// It made `f` times the size, its top-left corner where it is.
    pub fn scaled(&self, f: f32) -> Item {
        match self.clone() {
            Item::Text { at, text, size, color } => Item::Text { at, text, size: size * f, color },
        }
    }
}

/// What text whose top-left corner is at `at` covers, a letter wide at
/// least, as wide as the UI draws its longest line.
pub fn text_rect(at: Vec2, text: &str, size: f32) -> Rect {
    let width = text.split('\n').map(ui_width).fold(CHAR_WIDTH, f32::max) * size;
    let rows = text.split('\n').count() as f32;
    Rect { min: at, max: at + Vec2::new(width, rows * LINE_HEIGHT * size) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_covers_its_lines_a_letter_wide_at_least() {
        let r = text_rect(Vec2::new(10.0, 20.0), "ab\nabcd", 10.0);
        assert_eq!(r.min, Vec2::new(10.0, 20.0));
        assert!((r.size() - Vec2::new(4.0 * CHAR_WIDTH * 10.0, 2.0 * LINE_HEIGHT * 10.0)).length() < 1e-4);
        assert_eq!(text_rect(Vec2::ZERO, "", TEXT_SIZE).size(), CELL);
    }

    #[test]
    fn items_move_and_grow_from_their_corner() {
        let t = Item::Text { at: Vec2::ZERO, text: "ab".into(), size: 10.0, color: [0.0; 3] };
        let r = t.bounds();
        assert_eq!(t.moved(Vec2::ONE).bounds().min, Vec2::ONE);
        let big = t.scaled(2.0).bounds();
        assert_eq!(big.min, r.min);
        assert!((big.size() - 2.0 * r.size()).length() < 1e-4);
        assert!(t.touches(Rect { min: r.max, max: r.max + 1.0 }));
        assert!(!t.touches(Rect { min: r.max + 0.1, max: r.max + 1.0 }));
    }
}
