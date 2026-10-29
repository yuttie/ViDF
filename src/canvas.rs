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

/// The first line of what a canvas is stored as, which says how the rest
/// is written: an item a line, its kind and then its fields.
const HEADER: &str = "ViDF canvas 1";

/// `items` as they are stored, in text.
pub fn encode(items: &[Item]) -> String {
    let mut out = format!("{HEADER}\n");
    for it in items {
        // As few digits as read back as they were.
        let line = match it {
            Item::Text { at, text, size, color: [r, g, b] } => {
                format!("text {} {} {size} {r} {g} {b} {}", at.x, at.y, escape(text))
            }
        };
        out += &line;
        out.push('\n');
    }
    out
}

/// The items `encode` wrote as `s`, or why they cannot be read.
pub fn decode(s: &str) -> Result<Vec<Item>, String> {
    let mut lines = s.lines();
    if lines.next() != Some(HEADER) {
        return Err("not a canvas ViDF knows".into());
    }
    lines.enumerate().map(|(i, line)| item(line).ok_or_else(|| format!("line {} not understood", i + 2))).collect()
}

fn item(line: &str) -> Option<Item> {
    let (kind, rest) = line.split_once(' ')?;
    let num = |s: Option<&str>| s?.parse::<f32>().ok().filter(|v| v.is_finite());
    match kind {
        "text" => {
            // The text last, as it may have spaces.
            let mut f = rest.splitn(7, ' ');
            let mut n = || num(f.next());
            let (x, y, size, r, g, b) = (n()?, n()?, n()?, n()?, n()?, n()?);
            let text = unescape(f.next()?)?;
            Some(Item::Text { at: Vec2::new(x, y), text, size, color: [r, g, b] })
        }
        _ => None,
    }
}

/// `text` on one line: its line breaks and backslashes after a backslash.
fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n")
}

fn unescape(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next()? {
                'n' => '\n',
                '\\' => '\\',
                _ => return None,
            },
            c => c,
        });
    }
    Some(out)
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
    fn items_read_back_as_they_were_written() {
        let items = vec![
            Item::Text { at: Vec2::new(-1.5, 1e-3), text: "a\\n b\nc \\\\ 日本\n".into(), size: 12.0, color: [0.1, 0.3, 0.8] },
            Item::Text { at: Vec2::new(1e7, -0.0), text: String::new(), size: 0.1, color: [1.0; 3] },
        ];
        let s = encode(&items);
        assert_eq!(s.lines().count(), 3);
        assert_eq!(decode(&s), Ok(items));
        assert_eq!(decode(HEADER), Ok(vec![]));
    }

    #[test]
    fn what_is_not_a_canvas_is_refused() {
        assert!(decode("").is_err());
        assert!(decode("ViDF canvas 2\n").is_err());
        for line in ["text 1 2 3 4 5 6", "text 1 2 3 4 5 x y", "text 1 2 3 4 5 NaN y", "text 1 2 3 4 5 6 a\\b", "shape 1 2"] {
            assert_eq!(decode(&format!("{HEADER}\n{line}\n")), Err("line 2 not understood".into()), "{line}");
        }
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
