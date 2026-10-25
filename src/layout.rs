//! Where pages are put on screen, which leaves the PDF as it is.
//!
//! Pages are laid out as the characters of monospace text: in rows of
//! cells, each holding a page or nothing, and lined up in columns. Each
//! column is as wide as its widest page and each row as tall as its
//! tallest; a page is centred in its column and at the top of its row.
//! A column or row of empty cells is as wide or tall as the widest or
//! tallest page, as a space or a blank line takes room in text.
//!
//! A layout is written as text too: pages in a row by number or range,
//! `_` for an empty cell, and `|` between rows, as in `1-6 8 | _ _ 7 | 9-`.
//! Pages left out are not shown.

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

    /// The layout `spec` writes, of `n` pages, or why it is none.
    pub fn parse(spec: &str, n: usize) -> Result<Self, String> {
        if n == 0 {
            return Err("no pages".into());
        }
        let mut rows = vec![vec![]];
        let mut seen = vec![false; n];
        for word in spec.replace('|', " | ").split_whitespace() {
            let page = |s: &str| match s.parse::<usize>() {
                Ok(p) if (1..=n).contains(&p) => Ok(p - 1),
                Ok(p) => Err(format!("no page {p}")),
                Err(_) => Err(format!("not a page: {word}")),
            };
            let cells: Vec<Option<usize>> = match word {
                "|" => {
                    rows.push(vec![]);
                    continue;
                }
                "_" => vec![None],
                _ => match word.split_once('-') {
                    Some((a, b)) => {
                        let a = if a.is_empty() { 0 } else { page(a)? };
                        let b = if b.is_empty() { n.saturating_sub(1) } else { page(b)? };
                        if a <= b { (a..=b).map(Some).collect() } else { (b..=a).rev().map(Some).collect() }
                    }
                    None => vec![Some(page(word)?)],
                },
            };
            for p in cells.iter().flatten() {
                if std::mem::replace(&mut seen[*p], true) {
                    return Err(format!("page {} twice", p + 1));
                }
            }
            rows.last_mut().unwrap().extend(cells);
        }
        if !seen.contains(&true) {
            return Err("no pages".into());
        }
        Ok(Layout { rows })
    }

    /// The layout written as `parse` reads it, with runs of pages up or
    /// down as ranges.
    pub fn spec(&self) -> String {
        let mut words = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            if i > 0 {
                words.push("|".to_owned());
            }
            let mut cells = row.iter().peekable();
            while let Some(&cell) = cells.next() {
                let Some(a) = cell else {
                    words.push("_".into());
                    continue;
                };
                let (mut b, mut up) = (a, None);
                while let Some(&&Some(c)) = cells.peek() {
                    if !(c == b + 1 || c + 1 == b) || up.is_some_and(|up| up != (c > b)) {
                        break;
                    }
                    (b, up) = (c, Some(c > b));
                    cells.next();
                }
                words.push(if a == b { format!("{}", a + 1) } else { format!("{}-{}", a + 1, b + 1) });
            }
        }
        words.join(" ")
    }

    /// The page `cols` pages right of `page`, or with `cols` 0, `rows`
    /// rows with pages down, back for negative counts. Across, it is the
    /// nearest page in the row past empty cells; down or up, the page
    /// nearest to its column in the nearest row with pages, as `j` and `k`
    /// go in text.
    pub fn beside(&self, page: usize, rows: isize, cols: isize) -> Option<usize> {
        let at = |row: &Vec<Option<usize>>| row.iter().position(|&p| p == Some(page));
        let (r, c) = self.rows.iter().enumerate().find_map(|(r, row)| Some((r, at(row)?)))?;
        if cols != 0 {
            let row = &self.rows[r];
            let across: Vec<usize> =
                if cols > 0 { row[c + 1..].iter().flatten().copied().collect() } else { row[..c].iter().rev().flatten().copied().collect() };
            return across.into_iter().take(cols.unsigned_abs()).next_back();
        }
        let below = |r: usize| if rows > 0 { r + 1..self.rows.len() } else { 0..r };
        let mut found = None;
        let mut from = r;
        for _ in 0..rows.unsigned_abs() {
            let mut near = below(from).filter(|&r| self.rows[r].iter().any(Option::is_some));
            let Some(r) = (if rows > 0 { near.next() } else { near.next_back() }) else { break };
            from = r;
            let cells = self.rows[r].iter().enumerate().filter_map(|(i, p)| Some((i.abs_diff(c), (*p)?)));
            found = cells.min_by_key(|&(d, _)| d).map(|(_, p)| p);
        }
        found
    }

    /// The pages of each row, left to right.
    pub fn rows(&self) -> impl Iterator<Item = impl Iterator<Item = usize>> {
        self.rows.iter().map(|row| row.iter().flatten().copied())
    }

    /// The number of columns.
    pub fn column_count(&self) -> usize {
        self.rows.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// The centre x and the top of each page, in points from the middle
    /// of the top edge of what is laid out, none for pages left out, and
    /// the size of that, for pages of `sizes` with `gap` points between
    /// the rows and columns.
    pub fn place(&self, sizes: &[Vec2], gap: f32) -> (Vec<Option<Vec2>>, Vec2) {
        let size = |cell: &Option<usize>| cell.map_or(Vec2::ZERO, |p| sizes[p]);
        let largest = self.rows.iter().flatten().map(size).fold(Vec2::ZERO, Vec2::max);
        let n = self.column_count();
        let mut widths = vec![0.0f32; n];
        for row in &self.rows {
            for (w, cell) in widths.iter_mut().zip(row) {
                *w = w.max(size(cell).x);
            }
        }
        for (c, w) in widths.iter_mut().enumerate() {
            if self.rows.iter().all(|row| row.get(c).is_none_or(Option::is_none)) {
                *w = largest.x;
            }
        }
        // Where columns and rows are and the size of them all come from
        // the same sums, in f64, so that past thousands of pages the last
        // still ends where the size does.
        let mut middles = Vec::with_capacity(n);
        let mut x = 0.0;
        for &w in &widths {
            middles.push(x + f64::from(w) / 2.0);
            x += f64::from(w + gap);
        }
        let width = (x - f64::from(gap)).max(0.0);
        let mut at = vec![None; sizes.len()];
        let mut y = 0.0;
        for row in &self.rows {
            for (c, cell) in row.iter().enumerate() {
                if let Some(p) = *cell {
                    at[p] = Some(Vec2::new((middles[c] - width / 2.0) as f32, y as f32));
                }
            }
            let height = row.iter().map(|c| size(c).y).fold(0.0, f32::max);
            y += f64::from(if row.iter().all(Option::is_none) { largest.y } else { height } + gap);
        }
        (at, Vec2::new(width as f32, (y - f64::from(gap)).max(0.0) as f32))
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
    fn long_rows_end_where_their_width_does() {
        // Summed apart in f32, the last of 10000 A4 pages ended 713 points
        // short of the right edge.
        let sizes = vec![Vec2::new(595.276, 841.89); 10_000];
        let (at, size) = Layout::horizontal(sizes.len()).place(&sizes, 12.0);
        let edge = |p: usize, side: f32| at[p].unwrap().x + side * sizes[p].x / 2.0;
        assert!((edge(0, -1.0) + size.x / 2.0).abs() < 1.0, "{} {}", edge(0, -1.0), size.x);
        assert!((edge(9999, 1.0) - size.x / 2.0).abs() < 1.0, "{} {}", edge(9999, 1.0), size.x);
        assert!((1..sizes.len()).all(|p| (edge(p, -1.0) - edge(p - 1, 1.0) - 12.0).abs() < 1.0));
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
    fn empty_cells_take_the_room_of_the_largest_page() {
        // 1 _ 3
        //
        // 4
        let sizes = [Vec2::new(100.0, 200.0), Vec2::new(50.0, 300.0), Vec2::new(100.0, 100.0), Vec2::new(100.0, 100.0)];
        let (at, size) = Layout::parse("1 _ 3 | | 4", 4).unwrap().place(&sizes, 10.0);
        assert_eq!(at, vec![Some(Vec2::new(-110.0, 0.0)), None, Some(Vec2::new(110.0, 0.0)), Some(Vec2::new(-110.0, 420.0))]);
        assert_eq!(size, Vec2::new(320.0, 520.0));
    }

    #[test]
    fn specs_read_pages_ranges_gaps_and_rows() {
        let rows = |s: &str| Layout::parse(s, 9).map(|l| l.rows);
        let cells = |r: &[&[usize]]| r.iter().map(|r| r.iter().map(|&p| p.checked_sub(1)).collect()).collect();
        assert_eq!(rows("1-6 8 | _ _ 7 | 9-"), Ok(cells(&[&[1, 2, 3, 4, 5, 6, 8], &[0, 0, 7], &[9]])));
        assert_eq!(rows("-2|3  5-4"), Ok(cells(&[&[1, 2], &[3, 5, 4]])));
        assert_eq!(rows("1 |"), Ok(cells(&[&[1], &[]])));
        assert_eq!(rows("1 10"), Err("no page 10".into()));
        assert_eq!(rows("0"), Err("no page 0".into()));
        assert_eq!(rows("1-3 2"), Err("page 2 twice".into()));
        assert_eq!(rows("1 x"), Err("not a page: x".into()));
        assert_eq!(rows("1-x"), Err("not a page: 1-x".into()));
        assert_eq!(rows("_ |"), Err("no pages".into()));
        assert_eq!(Layout::parse("-", 0), Err("no pages".into()));
    }

    #[test]
    fn specs_write_what_they_read() {
        for spec in ["1-6 8 | _ _ 7 | 9", "1 | 2 | 3-9", "9-1", "_ 1 | 2-3 | 4-5 | 6-7 | 8-9", "3 | | _", "1-3 5-4"] {
            assert_eq!(Layout::parse(spec, 9).unwrap().spec(), spec);
        }
        assert_eq!(Layout::columns(5, 2).spec(), "1-2 | 3-4 | 5");
    }

    #[test]
    fn pages_beside_are_across_and_in_the_nearest_rows() {
        // 1 2 _ 4
        //   _
        // _ _ 3
        //     5 6
        let l = Layout::parse("1 2 _ 4 | _ | _ _ 3 | _ _ 5 6", 6).unwrap();
        let beside = |p: usize, r, c| l.beside(p - 1, r, c).map(|p| p + 1);
        assert_eq!(beside(2, 0, 1), Some(4));
        assert_eq!(beside(1, 0, 2), Some(4));
        assert_eq!(beside(1, 0, 3), Some(4));
        assert_eq!(beside(4, 0, -1), Some(2));
        assert_eq!(beside(1, 0, -1), None);
        assert_eq!(beside(4, 1, 0), Some(3));
        assert_eq!(beside(1, 1, 0), Some(3));
        assert_eq!(beside(4, 2, 0), Some(6));
        assert_eq!(beside(6, -1, 0), Some(3));
        assert_eq!(beside(5, -2, 0), Some(2));
        assert_eq!(beside(5, -5, 0), Some(2));
        assert_eq!(beside(5, 1, 0), None);
        assert_eq!(beside(1, -1, 0), None);
    }

    #[test]
    fn nothing_laid_out_takes_no_room() {
        assert_eq!(Layout::vertical(0).place(&[], 10.0), (vec![], Vec2::ZERO));
    }
}
