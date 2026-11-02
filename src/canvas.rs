//! The canvas: a space of its own beside the pages, without edges, where
//! parts of pages, text and drawings go anywhere, as on the pages of a
//! notebook. Other viewers never show it.
//!
//! A canvas unit is a point of a page clipped at its own size, and y
//! grows down, as on pages.

use std::sync::Arc;

use crate::annot::{ui_width, CHAR_WIDTH, LINE_HEIGHT};
use crate::geom::{Rect, Vec2};

/// The size of text written on the canvas, in canvas units.
pub const TEXT_SIZE: f32 = 12.0;

/// A cell of the grid the cursor moves on: a letter of text wide and a
/// line high, from the origin.
pub const CELL: Vec2 = Vec2::new(CHAR_WIDTH * TEXT_SIZE, LINE_HEIGHT * TEXT_SIZE);

/// How wide lines are drawn by hand, in canvas units: about as a pen
/// writes on paper.
pub const INK_WIDTH: f32 = 1.5;

/// How many times larger or smaller than it is made an item may grow:
/// far enough for a letter to fill a screen or a page to shrink to a
/// stamp, and no further, where sizes round to nothing or to infinity
/// and do not read back.
pub const MAX_GROWTH: f32 = 64.0;

/// What is put on the canvas, drawn in order, each over those before.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// Text in lines as written, its top-left corner at `at`.
    Text { at: Vec2, text: String, size: f32, color: [f32; 3] },
    /// A line drawn by hand through `points`, `width` wide, its points
    /// shared by the copies kept to undo.
    Ink { points: Arc<[Vec2]>, width: f32, color: [f32; 3] },
    /// The part `rect` of `page`, in the page's points, drawn `scale`
    /// canvas units a point with its top-left corner at `at`. It is of
    /// the PDF as other programs leave it, not copied out of it.
    Clip { page: usize, rect: Rect, at: Vec2, scale: f32 },
}

impl Item {
    /// What it covers.
    pub fn bounds(&self) -> Rect {
        match self {
            Item::Text { at, text, size, .. } => text_rect(*at, text, *size),
            Item::Ink { points, width, .. } => {
                let (min, max) = points.iter().fold((Vec2::MAX, Vec2::MIN), |(lo, hi), &p| (lo.min(p), hi.max(p)));
                Rect { min: min - width / 2.0, max: max + width / 2.0 }
            }
            Item::Clip { rect, at, scale, .. } => Rect { min: *at, max: *at + rect.size() * *scale },
        }
    }

    /// Whether some of it is in `r`.
    pub fn touches(&self, r: Rect) -> bool {
        let b = self.bounds();
        let overlaps = b.max.cmpge(r.min).all() && b.min.cmple(r.max).all();
        match self {
            Item::Text { .. } | Item::Clip { .. } => overlaps,
            Item::Ink { points, width, .. } => {
                let r = Rect { min: r.min - width / 2.0, max: r.max + width / 2.0 };
                overlaps && (r.contains(points[0]) || points.windows(2).any(|s| segment_meets(s[0], s[1], r)))
            }
        }
    }

    /// Whether the line from `a` to `b` comes within `reach` of it, as an
    /// eraser sweeps; only lines drawn by hand are erased.
    pub fn erased_by(&self, a: Vec2, b: Vec2, reach: f32) -> bool {
        let Item::Ink { points, width, .. } = self else { return false };
        let reach = reach + width / 2.0;
        let near = |c: Vec2, d: Vec2| segments_apart(a, b, c, d) <= reach;
        near(points[0], points[0]) || points.windows(2).any(|s| near(s[0], s[1]))
    }

    /// It moved by `by`.
    pub fn moved(&self, by: Vec2) -> Item {
        match self.clone() {
            Item::Text { at, text, size, color } => Item::Text { at: at + by, text, size, color },
            Item::Ink { points, width, color } => Item::Ink { points: points.iter().map(|&p| p + by).collect(), width, color },
            Item::Clip { page, rect, at, scale } => Item::Clip { page, rect, at: at + by, scale },
        }
    }

    /// How large it is, as its letters, its line or a point of its page
    /// are, and how large that is as it is made.
    fn size(&self) -> (f32, f32) {
        match self {
            Item::Text { size, .. } => (*size, TEXT_SIZE),
            Item::Ink { width, .. } => (*width, INK_WIDTH),
            Item::Clip { scale, .. } => (*scale, 1.0),
        }
    }

    /// Whether it is as ViDF writes it and reads it back: of finite
    /// numbers, within `MAX_GROWTH` of the size it is made at, a line
    /// through some point, and a clip of some area of a page that MuPDF
    /// can number.
    pub fn valid(&self) -> bool {
        let (size, made) = self.size();
        let finite = |v: &[f32]| v.iter().all(|v| v.is_finite());
        let kind = match self {
            Item::Text { at, color, .. } => at.is_finite() && finite(color),
            Item::Ink { points, color, .. } => !points.is_empty() && points.iter().all(|p| p.is_finite()) && finite(color),
            Item::Clip { page, rect, at, .. } => {
                i32::try_from(*page).is_ok()
                    && rect.min.is_finite()
                    && rect.max.is_finite()
                    && rect.min.cmplt(rect.max).all()
                    && at.is_finite()
            }
        };
        kind && (made / MAX_GROWTH..=made * MAX_GROWTH).contains(&size)
    }

    /// It made `f` times the size, as far as `MAX_GROWTH` lets it grow or
    /// shrink, its top-left corner where it is.
    pub fn scaled(&self, f: f32) -> Item {
        let (size, made) = self.size();
        let to = (size * f).clamp(made / MAX_GROWTH, made * MAX_GROWTH);
        if to == size {
            return self.clone();
        }
        let corner = self.bounds().min;
        match self.clone() {
            Item::Text { at, text, color, .. } => Item::Text { at, text, size: to, color },
            // Its width with it, so that the corner of all it covers stays.
            Item::Ink { points, color, .. } => {
                let f = to / size;
                Item::Ink { points: points.iter().map(|&p| corner + (p - corner) * f).collect(), width: to, color }
            }
            Item::Clip { page, rect, at, .. } => Item::Clip { page, rect, at, scale: to },
        }
    }

    /// Its color, if it has one of its own.
    pub fn color_mut(&mut self) -> Option<&mut [f32; 3]> {
        match self {
            Item::Text { color, .. } | Item::Ink { color, .. } => Some(color),
            Item::Clip { .. } => None,
        }
    }
}

/// Whether the segment from `a` to `b` has a point in `r`, as Liang and
/// Barsky clip it.
fn segment_meets(a: Vec2, b: Vec2, r: Rect) -> bool {
    let d = b - a;
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [(-d.x, a.x - r.min.x), (d.x, r.max.x - a.x), (-d.y, a.y - r.min.y), (d.y, r.max.y - a.y)] {
        if p == 0.0 {
            if q < 0.0 {
                return false;
            }
        } else if p < 0.0 {
            t0 = t0.max(q / p);
        } else {
            t1 = t1.min(q / p);
        }
    }
    t0 <= t1
}

/// How far `p` is from the segment from `a` to `b`.
fn point_apart(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let d = b - a;
    let t = if d == Vec2::ZERO { 0.0 } else { ((p - a).dot(d) / d.length_squared()).clamp(0.0, 1.0) };
    (a + d * t - p).length()
}

/// How far the segments from `a` to `b` and from `c` to `d` are apart:
/// nothing where they cross.
fn segments_apart(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> f32 {
    let side = |p: Vec2, q: Vec2, r: Vec2| (q - p).perp_dot(r - p);
    let crosses = side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0;
    if crosses {
        return 0.0;
    }
    point_apart(a, c, d).min(point_apart(b, c, d)).min(point_apart(c, a, b)).min(point_apart(d, a, b))
}

/// `points` with as few of them left as keep the line within `tolerance`
/// of where it was, as Ramer, Douglas and Peucker simplify it, and each
/// put on a hundredth of a unit, which is as it is written.
pub fn simplify(points: &[Vec2], tolerance: f32) -> Vec<Vec2> {
    let round = |p: Vec2| (p * 100.0).round() / 100.0;
    if points.len() < 3 {
        return points.iter().map(|&p| round(p)).collect();
    }
    let mut keep = vec![false; points.len()];
    let (first, last) = (0, points.len() - 1);
    (keep[first], keep[last]) = (true, true);
    let mut spans = vec![(first, last)];
    while let Some((a, b)) = spans.pop() {
        let far = (a + 1..b).map(|i| (point_apart(points[i], points[a], points[b]), i)).max_by(|x, y| x.0.total_cmp(&y.0));
        if let Some((d, i)) = far.filter(|&(d, _)| d > tolerance) {
            let _ = d;
            keep[i] = true;
            spans.extend([(a, i), (i, b)]);
        }
    }
    let mut out: Vec<Vec2> = points.iter().zip(&keep).filter(|(_, k)| **k).map(|(&p, _)| round(p)).collect();
    out.dedup();
    out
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
            Item::Ink { points, width, color: [r, g, b] } => {
                let mut line = format!("ink {width} {r} {g} {b}");
                for p in points.iter() {
                    line += &format!(" {} {}", p.x, p.y);
                }
                line
            }
            Item::Clip { page, rect, at, scale } => {
                format!("clip {page} {} {} {} {} {} {} {scale}", rect.min.x, rect.min.y, rect.max.x, rect.max.y, at.x, at.y)
            }
        };
        out += &line;
        out.push('\n');
    }
    out
}

/// The items `encode` wrote as `s`, or why they cannot be read; those
/// that are not valid are not understood.
pub fn decode(s: &str) -> Result<Vec<Item>, String> {
    // Not `lines`, which would take a carriage return that ends text
    // for the end of the line.
    let mut lines = s.strip_suffix('\n').unwrap_or(s).split('\n');
    if lines.next() != Some(HEADER) {
        return Err("not a canvas ViDF knows".into());
    }
    let item = |line| item(line).filter(Item::valid);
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
        "ink" => {
            let nums: Vec<f32> = rest.split(' ').map(|f| num(Some(f))).collect::<Option<_>>()?;
            let [width, r, g, b, coords @ ..] = &nums[..] else { return None };
            if coords.is_empty() || coords.len() % 2 == 1 {
                return None;
            }
            let points = coords.chunks(2).map(|c| Vec2::new(c[0], c[1])).collect();
            Some(Item::Ink { points, width: *width, color: [*r, *g, *b] })
        }
        "clip" => {
            let mut f = rest.split(' ');
            let page = f.next()?.parse().ok()?;
            let mut n = || num(f.next());
            let (x0, y0, x1, y1, x, y, scale) = (n()?, n()?, n()?, n()?, n()?, n()?, n()?);
            let rect = Rect { min: Vec2::new(x0, y0), max: Vec2::new(x1, y1) };
            f.next().is_none().then_some(Item::Clip { page, rect, at: Vec2::new(x, y), scale })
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
            Item::Text { at: Vec2::new(1e7, -0.0), text: String::new(), size: TEXT_SIZE / MAX_GROWTH, color: [1.0; 3] },
            Item::Text { at: Vec2::ZERO, text: "a\r".into(), size: 12.0, color: [0.0; 3] },
        ];
        let s = encode(&items);
        assert_eq!(s.lines().count(), 4);
        assert_eq!(decode(&s), Ok(items));
        assert_eq!(decode(HEADER), Ok(vec![]));
    }

    fn ink(points: &[(f32, f32)]) -> Item {
        Item::Ink { points: points.iter().map(|&(x, y)| Vec2::new(x, y)).collect(), width: 2.0, color: [0.1, 0.2, 0.3] }
    }

    #[test]
    fn lines_read_back_as_they_were_written() {
        let items = vec![ink(&[(1.25, -3.5), (1e4, 0.01)]), ink(&[(0.0, 0.0)])];
        let s = encode(&items);
        assert_eq!(s.lines().nth(1), Some("ink 2 0.1 0.2 0.3 1.25 -3.5 10000 0.01"));
        assert_eq!(decode(&s), Ok(items));
        for line in ["ink 2 0.1 0.2 0.3", "ink 2 0.1 0.2 0.3 1", "ink 2 0.1 0.2 0.3 1 2 x 4", "ink 2 0.1 0.2"] {
            assert!(decode(&format!("{HEADER}\n{line}\n")).is_err(), "{line}");
        }
    }

    #[test]
    fn clips_read_back_as_they_were_written() {
        let clip = Item::Clip { page: 3, rect: Rect { min: Vec2::new(72.5, 100.0), max: Vec2::new(300.0, 250.25) }, at: Vec2::new(-5.0, 7.0), scale: 1.5 };
        let s = encode(std::slice::from_ref(&clip));
        assert_eq!(s.lines().nth(1), Some("clip 3 72.5 100 300 250.25 -5 7 1.5"));
        assert_eq!(decode(&s), Ok(vec![clip.clone()]));
        assert_eq!(clip.bounds(), Rect { min: Vec2::new(-5.0, 7.0), max: Vec2::new(-5.0 + 227.5 * 1.5, 7.0 + 150.25 * 1.5) });
        assert_eq!(clip.scaled(2.0).bounds().min, clip.bounds().min);
        for line in ["clip 3 72.5 100 300 250.25 -5 7", "clip 3 300 100 72.5 250.25 -5 7 1", "clip x 1 2 3 4 5 6 1", "clip 3 1 2 3 4 5 6 0", "clip 3 1 2 3 4 5 6 1 9"] {
            assert!(decode(&format!("{HEADER}\n{line}\n")).is_err(), "{line}");
        }
    }

    #[test]
    fn lines_are_touched_along_them_not_across_their_bounds() {
        // A diagonal, whose bounds the corner of the cell is in.
        let line = ink(&[(0.0, 0.0), (100.0, 100.0)]);
        let cell = |x: f32, y: f32| Rect { min: Vec2::new(x, y), max: Vec2::new(x + 7.0, y + 15.0) };
        assert!(line.touches(cell(45.0, 40.0)));
        assert!(!line.touches(cell(80.0, 0.0)));
        // Within half its width.
        assert!(line.touches(cell(51.5, 40.0)));
        assert!(ink(&[(5.0, 5.0)]).touches(cell(0.0, 0.0)));
        assert_eq!(line.bounds(), Rect { min: Vec2::splat(-1.0), max: Vec2::splat(101.0) });
    }

    #[test]
    fn erasers_take_lines_they_sweep_near() {
        let line = ink(&[(0.0, 0.0), (100.0, 0.0)]);
        // Across it, and along beside it.
        assert!(line.erased_by(Vec2::new(50.0, -10.0), Vec2::new(50.0, 10.0), 0.5));
        assert!(line.erased_by(Vec2::new(10.0, 3.0), Vec2::new(90.0, 3.0), 2.5));
        assert!(!line.erased_by(Vec2::new(10.0, 4.0), Vec2::new(90.0, 4.0), 2.5));
        assert!(ink(&[(5.0, 5.0)]).erased_by(Vec2::new(5.0, 6.0), Vec2::new(5.0, 6.0), 0.5));
        let text = Item::Text { at: Vec2::ZERO, text: "x".into(), size: 10.0, color: [0.0; 3] };
        assert!(!text.erased_by(Vec2::ZERO, Vec2::ONE, 10.0));
    }

    #[test]
    fn lines_drawn_keep_only_the_points_their_shape_needs() {
        let straight: Vec<Vec2> = (0..=100).map(|i| Vec2::new(i as f32, 2.0 * i as f32)).collect();
        assert_eq!(simplify(&straight, 0.1), [Vec2::ZERO, Vec2::new(100.0, 200.0)]);
        let corner = [Vec2::ZERO, Vec2::new(5.0, 0.05), Vec2::new(10.0, 0.0), Vec2::new(10.0, 10.0)];
        assert_eq!(simplify(&corner, 0.1), [Vec2::ZERO, Vec2::new(10.0, 0.0), Vec2::new(10.0, 10.0)]);
        assert_eq!(simplify(&[Vec2::new(1.234_567, 2.0)], 0.1), [Vec2::new(1.23, 2.0)]);
        // A dot stays a dot.
        assert_eq!(simplify(&[Vec2::ONE, Vec2::ONE, Vec2::ONE], 0.1), [Vec2::ONE]);
    }

    #[test]
    fn lines_move_and_grow_from_their_corner() {
        let line = ink(&[(10.0, 10.0), (20.0, 30.0)]);
        let r = line.bounds();
        let big = line.scaled(2.0).bounds();
        assert!((big.min - r.min).length() < 1e-4, "{big:?} {r:?}");
        assert!((big.size() - 2.0 * r.size()).length() < 1e-4);
        assert_eq!(line.moved(Vec2::ONE).bounds().min, r.min + 1.0);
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
    fn items_too_large_or_small_to_read_back_are_not_understood() {
        for line in [
            "text 0 0 165000 0 0 0 W",
            "text 0 0 0 0 0 0 W",
            "ink 0 0 0 0 1 2",
            "ink 1e9 0 0 0 1 2",
            "clip 3 1 2 3 4 5 6 65",
            "clip 3 1 2 1 4 5 6 1",
            "clip 2147483648 1 2 3 4 5 6 1",
        ] {
            assert!(decode(&format!("{HEADER}\n{line}\n")).is_err(), "{line}");
        }
        let largest = Item::Text { at: Vec2::ZERO, text: "W".into(), size: TEXT_SIZE * MAX_GROWTH, color: [0.0; 3] };
        assert_eq!(decode(&encode(std::slice::from_ref(&largest))), Ok(vec![largest]));
    }

    #[test]
    fn items_grow_and_shrink_only_as_far_as_they_read_back() {
        let t = Item::Text { at: Vec2::ZERO, text: "ab".into(), size: TEXT_SIZE, color: [0.0; 3] };
        let clip = Item::Clip { page: 0, rect: Rect { min: Vec2::ZERO, max: Vec2::ONE }, at: Vec2::ZERO, scale: 1.0 };
        for it in [t, clip, ink(&[(10.0, 10.0), (20.0, 30.0)])] {
            for f in [f32::INFINITY, 1.1f32.powf(1e5), 0.0, 1.1f32.powf(-1e5)] {
                let sized = it.scaled(f);
                assert!(sized.valid(), "{sized:?}");
                assert_eq!(decode(&encode(std::slice::from_ref(&sized))), Ok(vec![sized.clone()]));
                // As far as it goes, it stays.
                assert_eq!(sized.scaled(f), sized);
            }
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
