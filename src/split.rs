//! How windows share the screen, as Vim splits them.
//!
//! Windows are side by side or one above another, each split giving
//! each of its parts an equal share, as Vim's 'equalalways' keeps them.
//! Windows go by the numbers the editor keeps them by, which need not
//! be their order on screen. Rectangles here have y growing down.

use crate::geom::{Rect, Vec2};

#[derive(Clone, Debug, PartialEq)]
pub enum Split {
    Window(usize),
    /// Side by side, left to right.
    Across(Vec<Split>),
    /// One above another, top to bottom.
    Down(Vec<Split>),
}

impl Default for Split {
    fn default() -> Self {
        Split::Window(0)
    }
}

impl Split {
    fn node(across: bool, parts: Vec<Split>) -> Split {
        if across { Split::Across(parts) } else { Split::Down(parts) }
    }

    /// Whether the parts are side by side; none for a window.
    fn across(&self) -> Option<bool> {
        match self {
            Split::Window(_) => None,
            Split::Across(_) => Some(true),
            Split::Down(_) => Some(false),
        }
    }

    /// The windows in order on screen, top to bottom and left to right,
    /// as Vim counts them.
    pub fn order(&self) -> Vec<usize> {
        match self {
            Split::Window(w) => vec![*w],
            Split::Across(parts) | Split::Down(parts) => parts.iter().flat_map(Split::order).collect(),
        }
    }

    /// Puts window `new` above `at`, or left of it if `across`, as Vim's
    /// `:split` and `:vsplit` do.
    pub fn insert(&mut self, at: usize, new: usize, across: bool) -> bool {
        let same = self.across() == Some(across);
        match self {
            Split::Window(w) if *w == at => {
                *self = Split::node(across, vec![Split::Window(new), Split::Window(at)]);
                true
            }
            Split::Window(_) => false,
            Split::Across(parts) | Split::Down(parts) => match parts.iter().position(|p| *p == Split::Window(at)) {
                Some(i) if same => {
                    parts.insert(i, Split::Window(new));
                    true
                }
                _ => parts.iter_mut().any(|p| p.insert(at, new, across)),
            },
        }
    }

    /// Takes window `w` out, numbering those after it one less, and gives
    /// the window that takes its room: as in Vim, the one after it, or
    /// before it if it is last. None if `w` is the last window left.
    pub fn close(&mut self, w: usize) -> Option<usize> {
        let to = self.remove(w)?;
        self.renumber(w);
        Some(if to > w { to - 1 } else { to })
    }

    fn remove(&mut self, w: usize) -> Option<usize> {
        let (Split::Across(parts) | Split::Down(parts)) = self else { return None };
        let to = match parts.iter().position(|p| *p == Split::Window(w)) {
            Some(i) => {
                parts.remove(i);
                Some(match parts.get(i) {
                    Some(next) => next.order()[0],
                    None => *parts[i - 1].order().last().unwrap(),
                })
            }
            None => parts.iter_mut().find_map(|p| p.remove(w)),
        };
        if to.is_some() {
            self.tidy();
        }
        to
    }

    /// Keeps splits as Vim does: never of one part, nor of parts split
    /// the same way, which instead share in it.
    fn tidy(&mut self) {
        let across = self.across();
        let (Split::Across(parts) | Split::Down(parts)) = self else { return };
        let mut flat = Vec::new();
        for p in std::mem::take(parts) {
            if p.across() != across {
                flat.push(p);
            } else if let Split::Across(inner) | Split::Down(inner) = p {
                flat.extend(inner);
            }
        }
        *parts = flat;
        if parts.len() == 1 {
            *self = parts.pop().unwrap();
        }
    }

    fn renumber(&mut self, gone: usize) {
        match self {
            Split::Window(w) if *w > gone => *w -= 1,
            Split::Window(_) => {}
            Split::Across(parts) | Split::Down(parts) => parts.iter_mut().for_each(|p| p.renumber(gone)),
        }
    }

    /// Where each window is in `area`, in order on screen.
    pub fn rects(&self, area: Rect) -> Vec<(usize, Rect)> {
        let mut out = Vec::new();
        self.place(area, &mut out);
        out
    }

    fn place(&self, area: Rect, out: &mut Vec<(usize, Rect)>) {
        let (parts, across) = match self {
            Split::Window(w) => return out.push((*w, area)),
            Split::Across(parts) => (parts, true),
            Split::Down(parts) => (parts, false),
        };
        let n = parts.len() as f32;
        for (i, p) in parts.iter().enumerate() {
            let (a, b) = (i as f32 / n, (i + 1) as f32 / n);
            let size = area.size();
            let r = if across {
                let x = |t: f32| area.min.x + size.x * t;
                Rect { min: Vec2::new(x(a), area.min.y), max: Vec2::new(x(b), area.max.y) }
            } else {
                let y = |t: f32| area.min.y + size.y * t;
                Rect { min: Vec2::new(area.min.x, y(a)), max: Vec2::new(area.max.x, y(b)) }
            };
            p.place(r, out);
        }
    }

    /// The window `n` windows from `w` the way `dir` points, an axis of
    /// the screen, as far as there are, going along the line through `at`
    /// in `w`, from its top left in shares of its width and height, as
    /// Vim goes along the cursor's line or column; none if none is that way.
    pub fn beside(&self, w: usize, at: Vec2, dir: Vec2, n: usize) -> Option<usize> {
        let rects = self.rects(Rect { min: Vec2::ZERO, max: Vec2::ONE });
        let rect = |w: usize| rects.iter().find(|r| r.0 == w).map(|r| r.1);
        let r = rect(w)?;
        let mut p = r.min + at.clamp(Vec2::splat(0.001), Vec2::splat(0.999)) * r.size();
        let mut found = None;
        for _ in 0..n {
            let r = rect(found.unwrap_or(w))?;
            // Just past the edge that way.
            let edge = Vec2::select(dir.cmpgt(Vec2::ZERO), r.max, r.min) + dir * 1e-4;
            p = Vec2::select(dir.cmpeq(Vec2::ZERO), p, edge);
            match rects.iter().find(|(_, r)| p.cmpge(r.min).all() && p.cmplt(r.max).all()) {
                Some(&(next, _)) => found = Some(next),
                None => break,
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3 above 0, both left of 2, left of 1 above 4:
    ///
    /// ```text
    /// 3 | 2 | 1
    /// 0 |   | 4
    /// ```
    fn grid() -> Split {
        Split::Across(vec![
            Split::Down(vec![Split::Window(3), Split::Window(0)]),
            Split::Window(2),
            Split::Down(vec![Split::Window(1), Split::Window(4)]),
        ])
    }

    #[test]
    fn splits_go_above_and_left() {
        let mut s = Split::default();
        assert!(s.insert(0, 1, false));
        assert_eq!(s, Split::Down(vec![Split::Window(1), Split::Window(0)]));
        // Split the same way again, a third share each.
        assert!(s.insert(0, 2, false));
        assert_eq!(s.order(), [1, 2, 0]);
        // The other way, a split of its own.
        assert!(s.insert(2, 3, true));
        assert_eq!(s.order(), [1, 3, 2, 0]);
        assert!(!s.insert(9, 4, true));
        let rects = s.rects(Rect { min: Vec2::ZERO, max: Vec2::new(300.0, 300.0) });
        let at = |w| rects.iter().find(|r| r.0 == w).unwrap().1;
        assert_eq!(at(1), Rect { min: Vec2::ZERO, max: Vec2::new(300.0, 100.0) });
        assert_eq!(at(3), Rect { min: Vec2::new(0.0, 100.0), max: Vec2::new(150.0, 200.0) });
        assert_eq!(at(2), Rect { min: Vec2::new(150.0, 100.0), max: Vec2::new(300.0, 200.0) });
        assert_eq!(at(0).min, Vec2::new(0.0, 200.0));
    }

    #[test]
    fn closing_gives_the_room_to_the_window_after() {
        let mut s = Split::default();
        s.insert(0, 1, false);
        s.insert(0, 2, true);
        // 1
        // 2 0
        assert_eq!(s.order(), [1, 2, 0]);
        // 0 takes the room of 2, and once split no longer, goes into the
        // split above and below.
        assert_eq!(s.close(2), Some(0));
        assert_eq!(s, Split::Down(vec![Split::Window(1), Split::Window(0)]));
        // The last one gives it to the one before, numbered one less.
        let mut s = Split::Down(vec![Split::Window(0), Split::Window(2), Split::Window(1)]);
        assert_eq!(s.close(1), Some(1));
        assert_eq!(s, Split::Down(vec![Split::Window(0), Split::Window(1)]));
        assert_eq!(s.close(0), Some(0));
        assert_eq!(s, Split::Window(0));
        assert_eq!(s.close(0), None);
    }

    #[test]
    fn closing_merges_splits_made_the_same_way() {
        // 0 | 1 | 3, with 2 below 1: closing 2 leaves three side by side.
        let mut s = Split::Across(vec![
            Split::Window(0),
            Split::Down(vec![Split::Window(1), Split::Window(2)]),
            Split::Window(3),
        ]);
        assert_eq!(s.close(2), Some(1));
        assert_eq!(s, Split::Across(vec![Split::Window(0), Split::Window(1), Split::Window(2)]));
    }

    #[test]
    fn goes_to_the_window_beside_along_a_line() {
        let s = grid();
        let (left, right, up, down) = (Vec2::NEG_X, Vec2::X, Vec2::NEG_Y, Vec2::Y);
        let top = Vec2::new(0.5, 0.1);
        let bottom = Vec2::new(0.5, 0.9);
        assert_eq!(s.beside(3, top, right, 1), Some(2));
        assert_eq!(s.beside(3, top, right, 2), Some(1));
        // As far as there are.
        assert_eq!(s.beside(3, top, right, 9), Some(1));
        assert_eq!(s.beside(0, bottom, right, 9), Some(4));
        // Along the line through the point in 2.
        assert_eq!(s.beside(2, Vec2::new(0.5, 0.2), left, 1), Some(3));
        assert_eq!(s.beside(2, Vec2::new(0.5, 0.8), right, 1), Some(4));
        assert_eq!(s.beside(3, top, down, 1), Some(0));
        assert_eq!(s.beside(4, top, up, 1), Some(1));
        // None that way.
        assert_eq!(s.beside(3, top, left, 1), None);
        assert_eq!(s.beside(2, top, up, 1), None);
        assert_eq!(Split::default().beside(0, top, down, 1), None);
    }
}
