//! Per-page text model extracted from the PDF and the cursor motions over it.
//!
//! All coordinates are MuPDF page coordinates in points (y grows downwards).

use crate::annot::cjk;
use crate::geom::{Rect, Vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub ul: Vec2,
    pub ur: Vec2,
    pub ll: Vec2,
    pub lr: Vec2,
}

impl Quad {
    pub fn center(&self) -> Vec2 {
        (self.ul + self.ur + self.ll + self.lr) / 4.0
    }

    pub fn bbox(&self) -> Rect {
        let min = self.ul.min(self.ur).min(self.ll).min(self.lr);
        let max = self.ul.max(self.ur).max(self.ll).max(self.lr);
        Rect::from_corners(min, max)
    }

    /// The smallest quad covering all of `quads` that runs along the first
    /// one, so it follows the text direction even when the text is rotated.
    /// Raised or lowered glyphs, such as superscripts, make it taller
    /// rather than slanting its edges.
    pub fn enclosing<'a>(quads: impl IntoIterator<Item = &'a Quad>) -> Option<Quad> {
        let mut quads = quads.into_iter().peekable();
        let first = **quads.peek()?;
        let along = (first.ur - first.ul).try_normalize().unwrap_or(Vec2::X);
        let across = along.perp();
        let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        for q in quads {
            for c in [q.ul, q.ur, q.ll, q.lr] {
                let d = c - first.ul;
                let local = Vec2::new(d.dot(along), d.dot(across));
                lo = lo.min(local);
                hi = hi.max(local);
            }
        }
        let at = |s: f32, t: f32| first.ul + along * s + across * t;
        Some(Quad { ul: at(lo.x, lo.y), ur: at(hi.x, lo.y), ll: at(lo.x, hi.y), lr: at(hi.x, hi.y) })
    }
}

#[derive(Clone, Debug)]
pub struct Glyph {
    pub c: char,
    pub quad: Quad,
}

#[derive(Clone, Debug)]
pub struct Line {
    /// Glyph range `start..end` on the page.
    pub start: usize,
    pub end: usize,
    pub block: u32,
}

#[derive(Clone, Debug, Default)]
pub struct PageText {
    pub glyphs: Vec<Glyph>,
    pub lines: Vec<Line>,
    /// Line index of every glyph.
    pub line_of: Vec<u32>,
}

impl PageText {
    pub fn push_line(&mut self, block: u32, glyphs: impl IntoIterator<Item = Glyph>) {
        let start = self.glyphs.len();
        self.glyphs.extend(glyphs);
        let end = self.glyphs.len();
        if end == start {
            return;
        }
        let li = self.lines.len() as u32;
        self.line_of.resize(end, li);
        self.lines.push(Line { start, end, block });
    }

    fn line(&self, idx: usize) -> &Line {
        &self.lines[self.line_of[idx] as usize]
    }
}

/// A glyph position in the document, ordered in reading order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub page: usize,
    pub idx: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class_of(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

/// Text of the whole document; pages not extracted yet are `None`.
#[derive(Default)]
pub struct DocText {
    pub pages: Vec<Option<PageText>>,
    /// Pages left out of the layout, whose text is as if they had none.
    /// Text reads on across pages without text, but not across these:
    /// the text on either side is not shown as going on. Their matches
    /// and lines are found all the same, for a window that lays them out.
    pub hidden: Vec<bool>,
}

impl DocText {
    fn is_hidden(&self, page: usize) -> bool {
        self.hidden.get(page) == Some(&true)
    }

    /// Whether a page from `a` to `b` is hidden, so that text between
    /// them does not read on.
    pub fn hidden_between(&self, a: Pos, b: Pos) -> bool {
        (a.page.min(b.page)..=a.page.max(b.page)).any(|p| self.is_hidden(p))
    }

    pub fn page(&self, page: usize) -> Option<&PageText> {
        if self.is_hidden(page) {
            return None;
        }
        self.text_of(page)
    }

    /// The text of `page`, hidden or not, as another window may lay it out.
    pub fn text_of(&self, page: usize) -> Option<&PageText> {
        self.pages.get(page)?.as_ref().filter(|t| !t.glyphs.is_empty())
    }

    pub fn glyph(&self, p: Pos) -> Option<&Glyph> {
        self.page(p.page)?.glyphs.get(p.idx)
    }

    pub fn is_valid(&self, p: Pos) -> bool {
        self.glyph(p).is_some()
    }

    fn class(&self, p: Pos) -> Class {
        self.glyph(p).map_or(Class::Space, |g| class_of(g.c))
    }

    pub fn first_from(&self, page: usize) -> Option<Pos> {
        (page..self.pages.len()).find(|&i| self.page(i).is_some()).map(|page| Pos { page, idx: 0 })
    }

    pub fn last_until(&self, page: usize) -> Option<Pos> {
        let end = page.min(self.pages.len().checked_sub(1)?);
        (0..=end)
            .rev()
            .find_map(|i| self.page(i).map(|t| Pos { page: i, idx: t.glyphs.len() - 1 }))
    }

    /// The first glyph after `page` that its text reads on to, short of
    /// a hidden page.
    fn read_on(&self, page: usize) -> Option<Pos> {
        self.first_from(page + 1).filter(|q| !(page + 1..q.page).any(|i| self.is_hidden(i)))
    }

    /// The last glyph before `page` whose text reads on to it.
    fn read_back(&self, page: usize) -> Option<Pos> {
        self.last_until(page.checked_sub(1)?).filter(|q| !(q.page + 1..page).any(|i| self.is_hidden(i)))
    }

    /// The next glyph and whether a line boundary was crossed to reach it,
    /// none past the text that reads on.
    pub fn next(&self, p: Pos) -> Option<(Pos, bool)> {
        let t = self.page(p.page)?;
        if p.idx + 1 < t.glyphs.len() {
            let crossed = t.line_of[p.idx] != t.line_of[p.idx + 1];
            Some((Pos { idx: p.idx + 1, ..p }, crossed))
        } else {
            self.read_on(p.page).map(|q| (q, true))
        }
    }

    pub fn prev(&self, p: Pos) -> Option<(Pos, bool)> {
        let t = self.page(p.page)?;
        if p.idx > 0 {
            let crossed = t.line_of[p.idx] != t.line_of[p.idx - 1];
            Some((Pos { idx: p.idx - 1, ..p }, crossed))
        } else {
            self.read_back(p.page).map(|q| (q, true))
        }
    }

    pub fn char_fwd(&self, p: Pos) -> Pos {
        self.next(p).map_or(p, |(q, _)| q)
    }

    pub fn char_back(&self, p: Pos) -> Pos {
        self.prev(p).map_or(p, |(q, _)| q)
    }

    /// Vim `w`: start of the next word; line ends count as whitespace.
    pub fn word_fwd(&self, p: Pos) -> Pos {
        let c0 = self.class(p);
        let mut in_space = c0 == Class::Space;
        let mut q = p;
        while let Some((n, crossed)) = self.next(q) {
            q = n;
            let c = self.class(q);
            in_space |= crossed;
            if c == Class::Space {
                in_space = true;
            } else if in_space || c != c0 {
                return q;
            }
        }
        q
    }

    /// Vim `e`: end of the current or next word.
    pub fn word_end(&self, p: Pos) -> Pos {
        let Some((mut q, _)) = self.next(p) else { return p };
        while self.class(q) == Class::Space {
            match self.next(q) {
                Some((n, _)) => q = n,
                None => return q,
            }
        }
        let c = self.class(q);
        while let Some((n, false)) = self.next(q) {
            if self.class(n) != c {
                break;
            }
            q = n;
        }
        q
    }

    /// Vim `b`: start of the current or previous word.
    pub fn word_back(&self, p: Pos) -> Pos {
        let Some((mut q, _)) = self.prev(p) else { return p };
        while self.class(q) == Class::Space {
            match self.prev(q) {
                Some((n, _)) => q = n,
                None => return q,
            }
        }
        let c = self.class(q);
        while let Some((n, false)) = self.prev(q) {
            if self.class(n) != c {
                break;
            }
            q = n;
        }
        q
    }

    pub fn line_start(&self, p: Pos) -> Pos {
        self.page(p.page).map_or(p, |t| Pos { idx: t.line(p.idx).start, ..p })
    }

    pub fn line_end(&self, p: Pos) -> Pos {
        let Some(t) = self.page(p.page) else { return p };
        let l = t.line(p.idx);
        // Skip trailing whitespace so `$` lands on visible text.
        let idx = (l.start..l.end).rev().find(|&i| !t.glyphs[i].c.is_whitespace()).unwrap_or(l.end - 1);
        Pos { idx, ..p }
    }

    /// Vim `f`, or `F` back: the `n`th `c` on the line after `p`, found
    /// by its ASCII letter if full-width. As `t` and `T`, `till` stops
    /// next to it, and `again`, as `;` repeating them, skips one there,
    /// as Vim does but for a count, which goes on past it anyway.
    pub fn find_in_line(&self, p: Pos, c: char, forward: bool, till: bool, again: bool, n: usize) -> Option<Pos> {
        let t = self.page(p.page)?;
        let l = t.line(p.idx);
        let skip = usize::from(till && again && n == 1);
        let found = |i: &usize| fold(t.glyphs[*i].c) == fold(c);
        let idx = if forward {
            let i = (p.idx + 1 + skip..l.end).filter(found).nth(n.checked_sub(1)?)?;
            if till { i - 1 } else { i }
        } else {
            let i = (l.start..p.idx.saturating_sub(skip)).rev().filter(found).nth(n.checked_sub(1)?)?;
            if till { i + 1 } else { i }
        };
        Some(Pos { idx, ..p })
    }

    /// The glyph on `line` of `page` whose centre is horizontally closest to `x`.
    fn closest_in_line(&self, page: usize, line: usize, x: f32) -> Pos {
        let t = self.page(page).unwrap();
        let l = &t.lines[line];
        let idx = (l.start..l.end)
            .min_by(|&a, &b| {
                let da = (t.glyphs[a].quad.center().x - x).abs();
                let db = (t.glyphs[b].quad.center().x - x).abs();
                da.total_cmp(&db)
            })
            .unwrap();
        Pos { page, idx }
    }

    pub fn line_down(&self, p: Pos, x: f32) -> Pos {
        let Some(t) = self.page(p.page) else { return p };
        let li = t.line_of[p.idx] as usize;
        if li + 1 < t.lines.len() {
            self.closest_in_line(p.page, li + 1, x)
        } else {
            self.read_on(p.page).map_or(p, |q| self.closest_in_line(q.page, 0, x))
        }
    }

    pub fn line_up(&self, p: Pos, x: f32) -> Pos {
        let Some(t) = self.page(p.page) else { return p };
        let li = t.line_of[p.idx] as usize;
        if li > 0 {
            self.closest_in_line(p.page, li - 1, x)
        } else {
            match self.read_back(p.page) {
                Some(q) => {
                    let last = self.page(q.page).unwrap().lines.len() - 1;
                    self.closest_in_line(q.page, last, x)
                }
                None => p,
            }
        }
    }

    fn block_of(&self, p: Pos) -> (usize, u32) {
        let t = self.page(p.page).unwrap();
        (p.page, t.line(p.idx).block)
    }

    /// Vim `}`: start of the next text block.
    pub fn block_fwd(&self, p: Pos) -> Pos {
        if !self.is_valid(p) {
            return p;
        }
        let b0 = self.block_of(p);
        let mut q = p;
        while let Some((n, _)) = self.next(q) {
            q = n;
            if self.block_of(q) != b0 {
                return q;
            }
        }
        q
    }

    /// Vim `{`: start of the current block, or of the previous one when
    /// already at a block start.
    pub fn block_back(&self, p: Pos) -> Pos {
        if !self.is_valid(p) {
            return p;
        }
        let start_of = |mut q: Pos| {
            let b = self.block_of(q);
            while let Some((n, _)) = self.prev(q) {
                if self.block_of(n) != b {
                    break;
                }
                q = n;
            }
            q
        };
        let s = start_of(p);
        if s != p {
            return s;
        }
        self.prev(p).map_or(p, |(q, _)| start_of(q))
    }

    /// The glyph nearest to point `at` on `page`, preferring the closest line.
    pub fn nearest(&self, page: usize, at: Vec2) -> Option<Pos> {
        self.nearest_in(page, at, Rect { min: Vec2::MIN, max: Vec2::MAX })
    }

    /// Like `nearest`, among the glyphs whose centre is across `area`, on
    /// the lines whose middle is down it.
    pub fn nearest_in(&self, page: usize, at: Vec2, area: Rect) -> Option<Pos> {
        let t = self.page(page)?;
        let across = |i: &usize| (area.min.x..=area.max.x).contains(&t.glyphs[*i].quad.center().x);
        // Of the glyphs across `area`, if any.
        let extent = |l: &Line| {
            let mut boxes = (l.start..l.end).filter(across).map(|i| t.glyphs[i].quad.bbox());
            let first = boxes.next()?;
            let (top, bot, last) = boxes.fold((first.min.y, first.max.y, first), |(top, bot, _), b| {
                (top.min(b.min.y), bot.max(b.max.y), b)
            });
            Some((top, bot, first.min.x, last.max.x))
        };
        let dist = |(top, bot, l0, l1): (f32, f32, f32, f32)| {
            let dy = if at.y < top { top - at.y } else if at.y > bot { at.y - bot } else { 0.0 };
            let dx = if at.x < l0 { l0 - at.x } else if at.x > l1 { at.x - l1 } else { 0.0 };
            dy * 4.0 + dx
        };
        let line = (0..t.lines.len())
            .filter_map(|li| Some((li, extent(&t.lines[li])?)))
            .filter(|(_, e)| (area.min.y..=area.max.y).contains(&((e.0 + e.1) / 2.0)))
            .min_by(|a, b| dist(a.1).total_cmp(&dist(b.1)))?
            .0;
        let l = &t.lines[line];
        let dx = |i: &usize| (t.glyphs[*i].quad.center().x - at.x).abs();
        let idx = (l.start..l.end).filter(across).min_by(|a, b| dx(a).total_cmp(&dx(b)))?;
        Some(Pos { page, idx })
    }

    /// The glyph whose box contains `at` on `page`, the nearest one to its
    /// centre if several do.
    pub fn glyph_at(&self, page: usize, at: Vec2) -> Option<Pos> {
        let t = self.page(page)?;
        let hits = t.glyphs.iter().enumerate().filter(|(_, g)| g.quad.bbox().contains(at));
        let (idx, _) = hits.min_by(|a, b| (a.1.quad.center() - at).length().total_cmp(&(b.1.quad.center() - at).length()))?;
        Some(Pos { page, idx })
    }

    /// Calls `f` with the glyph range of every line piece covered by `a..=b`.
    fn for_line_pieces(&self, a: Pos, b: Pos, mut f: impl FnMut(usize, &PageText, usize, usize)) {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        for page in a.page..=b.page {
            let Some(t) = self.text_of(page) else { continue };
            let s = if page == a.page { a.idx } else { 0 };
            let e = if page == b.page { b.idx } else { t.glyphs.len() - 1 };
            let mut i = s;
            while i <= e {
                let l = t.line(i);
                let piece_end = (l.end - 1).min(e);
                f(page, t, i, piece_end);
                i = piece_end + 1;
            }
        }
    }

    pub fn text_between(&self, a: Pos, b: Pos) -> String {
        let mut out = String::new();
        self.for_line_pieces(a, b, |_, t, s, e| {
            if !out.is_empty() {
                // Join hyphenated line breaks; otherwise a line break is a space.
                if out.ends_with('-') {
                    out.pop();
                } else {
                    out.push(' ');
                }
            }
            out.extend(t.glyphs[s..=e].iter().map(|g| g.c));
            let trimmed = out.trim_end().len();
            out.truncate(trimmed);
        });
        out
    }

    /// One quad per line piece covered by `a..=b`, trimmed of surrounding
    /// whitespace. Used both for selections and for highlight annotations.
    pub fn line_quads(&self, a: Pos, b: Pos) -> Vec<(usize, Quad)> {
        let mut out = Vec::new();
        self.for_line_pieces(a, b, |page, t, s, e| {
            let vis = |i: &usize| !t.glyphs[*i].c.is_whitespace();
            let (Some(s), Some(e)) = ((s..=e).find(vis), (s..=e).rev().find(vis)) else { return };
            out.extend(Quad::enclosing(t.glyphs[s..=e].iter().map(|g| &g.quad)).map(|q| (page, q)));
        });
        out
    }

    /// Case-insensitive search for `needle`, starting after (or before) `from`,
    /// that finds full-width letters by their ASCII ones. Matches may span
    /// line breaks within a page, which read as a space, as nothing after a
    /// hyphen, or as either beside Chinese, Japanese or Korean. Wraps around
    /// the document. Like Vim, with 'c' in its default 'cpoptions', it goes
    /// only to the matches shown.
    pub fn search(&self, from: Pos, needle: &str, forward: bool) -> Option<(Pos, Pos)> {
        let needle = folded(needle);
        if needle.is_empty() || self.pages.is_empty() {
            return None;
        }
        let n = self.pages.len();
        for k in 0..=n {
            let page = if forward { (from.page + k) % n } else { (from.page + n * 2 - k) % n };
            let hits = self.page(page).map_or_else(Vec::new, |t| Self::hits_on(page, t, &needle));
            let found = if k == 0 {
                if forward { hits.into_iter().find(|h| h.0 > from) } else { hits.into_iter().rev().find(|h| h.0 < from) }
            } else if k == n {
                // Wrapped back to the starting page: take matches on the other side.
                if forward { hits.into_iter().find(|h| h.0 <= from) } else { hits.into_iter().rev().find(|h| h.0 >= from) }
            } else if forward {
                hits.into_iter().next()
            } else {
                hits.into_iter().next_back()
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// Every match of `needle` on `page`, hidden or not, in reading order,
    /// matched as `search` does. As Vim shows them, each starts after the
    /// end of the one before, so none overlap.
    pub fn matches(&self, page: usize, needle: &str) -> Vec<(Pos, Pos)> {
        let needle = folded(needle);
        if needle.is_empty() {
            return vec![];
        }
        self.text_of(page).map_or_else(Vec::new, |t| Self::hits_on(page, t, &needle))
    }

    /// Matches of a folded, non-empty `needle` in `t`, the text of `page`,
    /// each starting after the end of the one before.
    fn hits_on(page: usize, t: &PageText, needle: &[char]) -> Vec<(Pos, Pos)> {
        // Flatten the page into chars with a glyph index for each.
        let mut chars: Vec<Flat> = Vec::with_capacity(t.glyphs.len());
        for (i, g) in t.glyphs.iter().enumerate() {
            if i > 0 && t.line_of[i] != t.line_of[i - 1] {
                // As printed, not as folded: "（" is Japanese, and "－" no hyphen.
                let prev = t.glyphs[i - 1].c;
                match chars.last_mut() {
                    // Either hyphenated ("con-tinuous") or a real hyphen ("state-of-the-art").
                    Some(last) if prev == '-' => last.optional = true,
                    Some(_) if !prev.is_whitespace() && !g.c.is_whitespace() => {
                        // Chinese, Japanese and Korean run on to the next line,
                        // but a search may have a space there.
                        let optional = cjk(prev) || cjk(g.c);
                        chars.push(Flat { c: ' ', glyph: i - 1, optional, line_break: true })
                    }
                    _ => {}
                }
            }
            chars.extend(g.c.to_lowercase().map(|c| Flat { c: fold(c), glyph: i, optional: false, line_break: false }));
        }
        let mut hits: Vec<(Pos, Pos)> = Vec::new();
        for s in 0..chars.len() {
            if chars[s].c != needle[0] {
                continue;
            }
            if let Some(end) = match_from(&chars, s + 1, &needle[1..]) {
                // A match from a line break starts on the next line; a line
                // break alone is no match.
                let Some(first) = chars[s..end].iter().find(|c| !c.line_break) else { continue };
                let hit = (Pos { page, idx: first.glyph }, Pos { page, idx: chars[end - 1].glyph });
                if hits.last().is_none_or(|last| hit.0 > last.1) {
                    hits.push(hit);
                }
            }
        }
        hits
    }
}

/// A character of a page flattened for searching.
struct Flat {
    c: char,
    glyph: usize,
    /// A hyphen before a line break, or the space of one between Chinese,
    /// Japanese or Korean, which a match may skip.
    optional: bool,
    /// The space a line break reads as, put on the glyph before it.
    line_break: bool,
}

/// `needle` as it is matched: lowercase and folded.
fn folded(needle: &str) -> Vec<char> {
    needle.to_lowercase().chars().map(fold).collect()
}

/// Full-width letters, digits and signs as the ASCII ones, and the
/// ideographic space as a space, so that a search finds either.
fn fold(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap(),
        '\u{3000}' => ' ',
        _ => c,
    }
}

/// The end of a match of `needle` that continues at `chars[at]`.
fn match_from(chars: &[Flat], at: usize, needle: &[char]) -> Option<usize> {
    let Some((&n, rest)) = needle.split_first() else { return Some(at) };
    let c = chars.get(at)?;
    if c.c == n
        && let Some(end) = match_from(chars, at + 1, rest)
    {
        return Some(end);
    }
    if c.optional { match_from(chars, at + 1, needle) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(lines: &[&str]) -> PageText {
        let mut t = PageText::default();
        for (li, s) in lines.iter().enumerate() {
            let y = li as f32 * 10.0;
            let glyphs = s.chars().enumerate().map(|(i, c)| {
                let x = i as f32 * 5.0;
                Glyph {
                    c,
                    quad: Quad {
                        ul: Vec2::new(x, y),
                        ur: Vec2::new(x + 5.0, y),
                        ll: Vec2::new(x, y + 8.0),
                        lr: Vec2::new(x + 5.0, y + 8.0),
                    },
                }
            });
            t.push_line(li as u32 / 2, glyphs);
        }
        t
    }

    fn doc() -> DocText {
        let pages = vec![Some(page(&["foo bar,baz", "qux quux", "next block"])), None, Some(page(&["second"]))];
        DocText { pages, ..Default::default() }
    }

    fn p(page: usize, idx: usize) -> Pos {
        Pos { page, idx }
    }

    #[test]
    fn word_motions() {
        let d = doc();
        assert_eq!(d.word_fwd(p(0, 0)), p(0, 4));
        assert_eq!(d.word_fwd(p(0, 4)), p(0, 7)); // "," is punctuation
        assert_eq!(d.word_fwd(p(0, 8)), p(0, 11)); // across the line break
        assert_eq!(d.word_end(p(0, 0)), p(0, 2));
        assert_eq!(d.word_end(p(0, 2)), p(0, 6));
        assert_eq!(d.word_back(p(0, 11)), p(0, 8));
        assert_eq!(d.word_back(p(0, 8)), p(0, 7));
    }

    #[test]
    fn crosses_empty_pages() {
        let d = doc();
        let last = d.last_until(0).unwrap();
        assert_eq!(d.word_fwd(last), p(2, 0));
        assert_eq!(d.char_back(p(2, 0)), last);
        assert_eq!(d.line_down(p(0, 20), 0.0), p(2, 0));
    }

    #[test]
    fn stops_at_hidden_pages() {
        let mut d = doc();
        d.pages[1] = Some(page(&["hidden"]));
        d.hidden = vec![false, true, false];
        let last = d.last_until(0).unwrap();
        assert_eq!(d.word_fwd(last), last);
        assert_eq!(d.char_back(p(2, 0)), p(2, 0));
        assert_eq!(d.line_down(last, 0.0), last);
        assert_eq!(d.line_up(p(2, 3), 0.0), p(2, 3));
        assert_eq!((d.block_fwd(last), d.block_back(p(2, 0))), (last, p(2, 0)));
        assert!(d.hidden_between(p(0, 0), p(2, 0)) && !d.hidden_between(p(2, 0), p(2, 3)));
        // Gone to, though, and searched past.
        assert_eq!((d.first_from(1), d.last_until(1)), (Some(p(2, 0)), Some(last)));
        assert_eq!(d.search(p(0, 0), "hidden", true), None);
        assert_eq!(d.search(p(0, 0), "second", true), Some((p(2, 0), p(2, 5))));
        // Its matches are found all the same, for a window that lays it out.
        assert_eq!(d.matches(1, "hidden"), [(p(1, 0), p(1, 5))]);
        assert_eq!(d.line_quads(p(1, 0), p(1, 5)).len(), 1);
    }

    #[test]
    fn line_motions() {
        let d = doc();
        // "foo bar,baz" -> line 2 "qux quux", keeps x
        assert_eq!(d.line_down(p(0, 5), 27.5), p(0, 16));
        assert_eq!(d.line_up(p(0, 16), 27.5), p(0, 5));
        assert_eq!(d.line_end(p(0, 1)), p(0, 10));
        assert_eq!(d.line_start(p(0, 15)), p(0, 11));
    }

    #[test]
    fn finds_in_line() {
        let d = doc();
        let f = |p, c, forward, till, again, n| d.find_in_line(p, c, forward, till, again, n);
        // "foo bar,baz": a at 5 and 9, b at 4 and 8.
        assert_eq!(f(p(0, 0), 'a', true, false, false, 1), Some(p(0, 5)));
        assert_eq!(f(p(0, 0), 'a', true, false, false, 2), Some(p(0, 9)));
        assert_eq!(f(p(0, 0), 'a', true, false, false, 3), None);
        assert_eq!(f(p(0, 0), 'a', true, true, false, 1), Some(p(0, 4)));
        assert_eq!(f(p(0, 10), 'b', false, false, false, 1), Some(p(0, 8)));
        assert_eq!(f(p(0, 10), 'b', false, true, false, 2), Some(p(0, 5)));
        // Not at the cursor, nor on the next line.
        assert_eq!(f(p(0, 4), 'b', true, false, false, 1), Some(p(0, 8)));
        assert_eq!(f(p(0, 4), 'q', true, false, false, 1), None);
        assert_eq!(f(p(0, 11), 'z', false, false, false, 1), None);
        // Next to it, t stays, and ; goes on to the next.
        assert_eq!(f(p(0, 4), 'a', true, true, false, 1), Some(p(0, 4)));
        assert_eq!(f(p(0, 4), 'a', true, true, true, 1), Some(p(0, 8)));
        assert_eq!(f(p(0, 6), 'a', false, true, false, 1), Some(p(0, 6)));
        assert_eq!(f(p(0, 6), 'a', false, true, true, 1), None);
        assert_eq!(f(p(0, 6), 'b', false, true, true, 1), Some(p(0, 5)));
        // With a count, the one next to it counts, as in Vim.
        assert_eq!(f(p(0, 4), 'a', true, true, true, 2), Some(p(0, 8)));
        assert_eq!(f(p(0, 10), 'a', false, true, true, 2), Some(p(0, 6)));
        // Case matters, as in Vim; full width does not.
        assert_eq!(f(p(0, 0), 'B', true, false, false, 1), None);
        let d = DocText { pages: vec![Some(page(&["前提（ＰＤＦ）"]))], ..Default::default() };
        assert_eq!(d.find_in_line(p(0, 0), '(', true, false, false, 1), Some(p(0, 2)));
        assert_eq!(d.find_in_line(p(0, 0), 'D', true, false, false, 1), Some(p(0, 4)));
        assert_eq!(d.find_in_line(p(0, 6), '提', false, false, false, 1), Some(p(0, 1)));
    }

    #[test]
    fn blocks() {
        let d = doc();
        assert_eq!(d.block_fwd(p(0, 3)), p(0, 19));
        assert_eq!(d.block_back(p(0, 22)), p(0, 19));
        assert_eq!(d.block_back(p(0, 19)), p(0, 0));
    }

    #[test]
    fn text_and_quads() {
        let d = doc();
        assert_eq!(d.text_between(p(0, 4), p(0, 13)), "bar,baz qux");
        let q = d.line_quads(p(0, 4), p(0, 13));
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].1.ul, Vec2::new(20.0, 0.0));
        assert_eq!(q[0].1.ur, Vec2::new(55.0, 0.0));
    }

    #[test]
    fn search_joins_line_breaks() {
        let d = DocText { pages: vec![Some(page(&["foo ", "bar con-", "tinuous state-of-the-", "art"]))], ..Default::default() };
        assert_eq!(d.search(p(0, 0), "foo bar", true), Some((p(0, 0), p(0, 6))));
        assert_eq!(d.search(p(0, 0), "continuous", true), Some((p(0, 8), p(0, 18))));
        assert_eq!(d.search(p(0, 0), "con- tinuous", true), None);
        assert_eq!(d.search(p(0, 0), "state-of-the-art", true), Some((p(0, 20), p(0, 35))));
    }

    #[test]
    fn matches_start_after_line_breaks() {
        let d = DocText { pages: vec![Some(page(&["one of", "the end"]))], ..Default::default() };
        // On the next line, not on the "f" before the line break.
        assert_eq!(d.matches(0, " the"), [(p(0, 6), p(0, 8))]);
        assert_eq!(d.search(p(0, 0), " the", true), Some((p(0, 6), p(0, 8))));
        // A line break alone is no match, as no glyph shows it.
        assert_eq!(d.matches(0, " "), [(p(0, 3), p(0, 3)), (p(0, 9), p(0, 9))]);
    }

    #[test]
    fn chinese_japanese_and_korean_run_on_to_the_next_line() {
        let lines = ["操作を前提", "としており", "한국어 문", "단", "end", "next", "PDF", "を開く", "PDF"];
        let d = DocText { pages: vec![Some(page(&lines))], ..Default::default() };
        assert_eq!(d.matches(0, "前提として"), [(p(0, 3), p(0, 7))]);
        // With a space where the line breaks, too.
        assert_eq!(d.matches(0, "前提 として"), [(p(0, 3), p(0, 7))]);
        assert_eq!(d.matches(0, "문단"), [(p(0, 14), p(0, 15))]);
        // Others still read a space there.
        assert_eq!(d.matches(0, "endnext"), []);
        assert_eq!(d.search(p(0, 0), "end next", true), Some((p(0, 16), p(0, 22))));
        // Either side of the line break will do.
        assert_eq!(d.matches(0, "pdfを開くpdf"), [(p(0, 23), p(0, 31))]);
    }

    #[test]
    fn spaces_at_line_breaks_are_not_doubled() {
        // MuPDF gives a full-width space, such as one starting a paragraph, as a space.
        let d = DocText { pages: vec![Some(page(&["前提 ", "として", "前提", " として"]))], ..Default::default() };
        assert_eq!(d.matches(0, "前提 として"), [(p(0, 0), p(0, 5)), (p(0, 6), p(0, 11))]);
        assert_eq!(d.matches(0, "前提  として"), []);
    }

    #[test]
    fn full_width_letters_match_ascii_ones() {
        let d = DocText { pages: vec![Some(page(&["ＰＤＦ　ビューア", "a PDF"]))], ..Default::default() };
        assert_eq!(d.matches(0, "pdf"), [(p(0, 0), p(0, 2)), (p(0, 10), p(0, 12))]);
        assert_eq!(d.matches(0, "ＰＤＦ ビ"), [(p(0, 0), p(0, 4))]);
        // As typed through an input method, though MuPDF gives a space.
        assert_eq!(d.matches(0, "ａ　ｐｄｆ"), [(p(0, 8), p(0, 12))]);
    }

    #[test]
    fn full_width_signs_run_on_to_the_next_line() {
        // As the Japanese they are, not the ASCII they are found by.
        let d = DocText { pages: vec![Some(page(&["文献（", "Smith", "番号０２０８－", "１９９７"]))], ..Default::default() };
        assert_eq!(d.matches(0, "（smith"), [(p(0, 2), p(0, 7))]);
        // Nor is "－" a hyphen there.
        assert_eq!(d.matches(0, "０２０８－ １９９７"), [(p(0, 10), p(0, 18))]);
        assert_eq!(d.matches(0, "０２０８１９９７"), []);
    }

    #[test]
    fn matches_do_not_overlap() {
        let d = DocText { pages: vec![Some(page(&["a ... aaaa"]))], ..Default::default() };
        assert_eq!(d.matches(0, ".."), [(p(0, 2), p(0, 3))]);
        assert_eq!(d.matches(0, "aa"), [(p(0, 6), p(0, 7)), (p(0, 8), p(0, 9))]);
        // Nor does the search go to one inside another, as in Vim.
        assert_eq!(d.search(p(0, 2), "..", true), Some((p(0, 2), p(0, 3))));
        assert_eq!(d.search(p(0, 6), "aa", true), Some((p(0, 8), p(0, 9))));
        assert_eq!(d.search(p(0, 8), "aa", false), Some((p(0, 6), p(0, 7))));
    }

    #[test]
    fn highlights_cover_raised_glyphs() {
        let v = Vec2::new;
        let glyph = |c, x: f32, top: f32, bottom: f32| Glyph {
            c,
            quad: Quad { ul: v(x, top), ur: v(x + 5.0, top), ll: v(x, bottom), lr: v(x + 5.0, bottom) },
        };
        // "x²", as with a footnote marker at the end of a line.
        let mut t = PageText::default();
        t.push_line(0, [glyph('x', 0.0, 2.0, 10.0), glyph('2', 5.0, 0.0, 5.0)]);
        let d = DocText { pages: vec![Some(t)], ..Default::default() };
        let q = d.line_quads(p(0, 0), p(0, 1));
        assert_eq!(q[0].1, Quad { ul: v(0.0, 0.0), ur: v(10.0, 0.0), ll: v(0.0, 10.0), lr: v(10.0, 10.0) });
        // Text rotated to run down the page keeps its orientation.
        let down = Quad { ul: v(10.0, 0.0), ur: v(10.0, 5.0), ll: v(2.0, 0.0), lr: v(2.0, 5.0) };
        assert_eq!(Quad::enclosing([&down]), Some(down));
    }

    #[test]
    fn search_wraps_and_spans_lines() {
        let d = doc();
        assert_eq!(d.search(p(0, 0), "BAZ qux", true), Some((p(0, 8), p(0, 13))));
        assert_eq!(d.search(p(0, 0), "second", true), Some((p(2, 0), p(2, 5))));
        assert_eq!(d.search(p(2, 0), "foo", true), Some((p(0, 0), p(0, 2))));
        assert_eq!(d.search(p(0, 0), "quux", false), Some((p(0, 15), p(0, 18))));
    }
}
