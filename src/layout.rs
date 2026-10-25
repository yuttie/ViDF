//! Where pages are put on screen, which leaves the PDF as it is.
//!
//! Pages are laid out as the characters of monospace text: in rows of
//! cells, each holding a page or nothing, and lined up in columns. Each
//! column is as wide as its widest page and each row as tall as its
//! tallest; a page is centred in its column and at the top of its row.

use crate::geom::Vec2;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    rows: Vec<Vec<Option<usize>>>,
}

impl Layout {
    /// Each of `n` pages in a row of its own.
    pub fn vertical(n: usize) -> Self {
        Layout::columns(n, 1)
    }

    /// All `n` pages in one row.
    pub fn horizontal(n: usize) -> Self {
        Layout::columns(n, n.max(1))
    }

    /// `n` pages in rows of `k`.
    pub fn columns(n: usize, k: usize) -> Self {
        let pages: Vec<_> = (0..n).map(Some).collect();
        Layout { rows: pages.chunks(k.max(1)).map(<[_]>::to_vec).collect() }
    }

    /// The number of columns.
    pub fn width(&self) -> usize {
        self.rows.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// The centre x and the top of each page, in points from the middle
    /// of the top edge of what is laid out, none for pages left out, and
    /// the size of that, for pages of `sizes` with `gap` points between
    /// the rows and columns.
    pub fn place(&self, sizes: &[Vec2], gap: f32) -> (Vec<Option<Vec2>>, Vec2) {
        let size = |cell: &Option<usize>| cell.map_or(Vec2::ZERO, |p| sizes[p]);
        let n = self.width();
        let mut widths = vec![0.0f32; n];
        for row in &self.rows {
            for (w, cell) in widths.iter_mut().zip(row) {
                *w = w.max(size(cell).x);
            }
        }
        let gaps = |n: usize| n.saturating_sub(1) as f32 * gap;
        let width = widths.iter().sum::<f32>() + gaps(n);
        let mut lefts = Vec::with_capacity(n);
        let mut x = -width / 2.0;
        for w in &widths {
            lefts.push(x);
            x += w + gap;
        }
        let mut at = vec![None; sizes.len()];
        let mut y = 0.0;
        for row in &self.rows {
            for (c, cell) in row.iter().enumerate() {
                if let Some(p) = *cell {
                    at[p] = Some(Vec2::new(lefts[c] + widths[c] / 2.0, y));
                }
            }
            y += row.iter().map(|c| size(c).y).fold(0.0, f32::max) + gap;
        }
        (at, Vec2::new(width, y - if self.rows.is_empty() { 0.0 } else { gap }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_stacks_pages_centred() {
        let sizes = [Vec2::new(600.0, 800.0), Vec2::new(400.0, 300.0)];
        let (at, size) = Layout::vertical(2).place(&sizes, 10.0);
        assert_eq!(at, vec![Some(Vec2::new(0.0, 0.0)), Some(Vec2::new(0.0, 810.0))]);
        assert_eq!(size, Vec2::new(600.0, 1110.0));
    }

    #[test]
    fn horizontal_puts_pages_side_by_side() {
        let sizes = [Vec2::new(600.0, 800.0), Vec2::new(400.0, 300.0)];
        let (at, size) = Layout::horizontal(2).place(&sizes, 10.0);
        assert_eq!(at, vec![Some(Vec2::new(-205.0, 0.0)), Some(Vec2::new(305.0, 0.0))]);
        assert_eq!(size, Vec2::new(1010.0, 800.0));
    }

    #[test]
    fn columns_line_up_at_their_widest_page() {
        // 0 1
        // 2
        let sizes = [Vec2::new(100.0, 100.0), Vec2::new(100.0, 50.0), Vec2::new(300.0, 100.0)];
        let (at, size) = Layout::columns(3, 2).place(&sizes, 10.0);
        assert_eq!(at, [(-55.0, 0.0), (155.0, 0.0), (-55.0, 110.0)].map(|(x, y)| Some(Vec2::new(x, y))).to_vec());
        assert_eq!(size, Vec2::new(410.0, 210.0));
    }

    #[test]
    fn nothing_laid_out_takes_no_room() {
        assert_eq!(Layout::vertical(0).place(&[], 10.0), (vec![], Vec2::ZERO));
    }
}
