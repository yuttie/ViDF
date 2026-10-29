//! The canvas as a window shows it in place of the pages. Its cursor is on
//! a cell of a grid as wide as the canvas, and keys move it and the view
//! as they move the cursor on the pages.

use super::*;
use crate::canvas::{text_rect, CELL, TEXT_SIZE};

/// The item at the cursor, outlined so that what keys act on is seen.
const AT_CURSOR: [f32; 4] = [0.25, 0.45, 1.0, 0.6];

impl Editor {
    /// Shows the canvas in the current window, or the pages again,
    /// leaving a selection or a note being placed, as going to another
    /// window leaves a selection.
    pub(super) fn toggle_canvas(&mut self) {
        self.on_canvas = !self.on_canvas;
        self.placing = None;
        self.mode = Mode::Normal;
        self.count = None;
        self.changed();
    }

    /// The cell of the canvas the cursor is on, in world positions.
    pub(super) fn canvas_cursor_world(&self) -> Rect {
        let v = &self.canvas_view;
        Rect::from_corners(v.canvas_to_world(self.canvas_cursor), v.canvas_to_world(self.canvas_cursor + CELL))
    }

    /// Scrolls as little as needed to show the cursor, with `SCROLL_OFF`
    /// around it.
    fn follow_canvas_cursor(&mut self) {
        let r = self.canvas_cursor_world();
        let margin = SCROLL_OFF * self.canvas_view.zoom;
        self.canvas_view.ensure_visible(r, margin);
    }

    /// The cells whose top-left corners are on screen, from the first to
    /// the last, in canvas units; the cell nearest the middle of the
    /// screen if none fits.
    fn cells_on_screen(&self) -> (Vec2, Vec2) {
        let v = &self.canvas_view;
        let vp = v.viewport();
        let (a, b) = (v.canvas_at(Vec2::new(vp.min.x, vp.max.y)), v.canvas_at(Vec2::new(vp.max.x, vp.min.y)));
        let first = (a / CELL).ceil();
        let last = ((b - CELL) / CELL).floor().max(first);
        (first * CELL, last * CELL)
    }

    /// Moves the cursor onto the screen by whole cells, if it is off it.
    fn keep_canvas_cursor_on_screen(&mut self) {
        let (first, last) = self.cells_on_screen();
        self.canvas_cursor = self.canvas_cursor.clamp(first, last);
    }

    /// Scrolls down by `by` canvas units, or up if negative, in whole
    /// lines of cells, and moves the cursor with it, as Vim's CTRL-D.
    fn scroll_canvas_with_cursor(&mut self, by: f32) {
        let by = (by / CELL.y).round() * CELL.y;
        self.canvas_view.scroll(Vec2::new(0.0, -by * self.canvas_view.zoom));
        self.canvas_cursor.y += by;
    }

    /// Zooms by `factor`, keeping the cursor where it is on screen.
    pub(super) fn zoom_canvas(&mut self, factor: f32) {
        let middle = self.canvas_cursor + CELL / 2.0;
        self.canvas_view.zoom_canvas_about(factor, middle);
        self.follow_canvas_cursor();
    }

    /// Gives the canvas a window of `size`, keeping what is at the top
    /// left of it there, and the cursor on screen if it was, as in a
    /// window of pages.
    pub(super) fn resize_canvas(&mut self, size: Vec2) {
        let v = &mut self.canvas_view;
        if v.size == size {
            return;
        }
        let shown = v.viewport().contains(self.canvas_cursor_world().center());
        let v = &mut self.canvas_view;
        v.center += (size - v.size) / 2.0 * Vec2::new(1.0, -1.0);
        v.size = size;
        if shown {
            self.follow_canvas_cursor();
        }
    }

    pub(super) fn canvas_normal(&mut self, k: Key, fx: &mut Vec<Effect>) {
        if !self.pending.is_empty() {
            let p = std::mem::take(&mut self.pending);
            self.canvas_prefixed(&p, k, fx);
            self.count = None;
            return;
        }
        if self.count_digit(k) || self.canvas_motion(k) {
            return;
        }
        let n = self.count.unwrap_or(1) as i32;
        match k {
            Key::Char(c @ ('g' | 'z' | ']' | '[' | '"' | 'c' | 'd' | 'Z')) => {
                self.pending.push(c);
                return;
            }
            Key::Ctrl('w') => {
                self.pending.push_str("^W");
                return;
            }
            Key::Char('+') | Key::Char('=') => self.zoom_canvas(1.1f32.powi(n)),
            Key::Char('-') => self.zoom_canvas(1.1f32.powi(-n)),
            Key::Ctrl('g') => {
                let n = self.canvas.len();
                self.message = format!("canvas: {n} item{}", if n == 1 { "" } else { "s" });
            }
            Key::Char('i') => self.start_canvas_insert(),
            Key::Char('x') => self.delete_at_canvas_cursor(),
            Key::Char('m') => self.start_move(),
            Key::Char('u') => self.undo(),
            Key::Ctrl('r') => self.redo(),
            Key::Ctrl('l') => self.hide_matches(),
            Key::Char(':') => self.start_line(Mode::Command),
            Key::Char('/' | '?') => self.fail("no search on the canvas"),
            Key::Ctrl('v') => self.fail(PASTE_HINT),
            _ => {}
        }
        self.count = None;
    }

    /// Moves the cursor or the view, and says whether `k` does.
    fn canvas_motion(&mut self, k: Key) -> bool {
        let n = self.count.unwrap_or(1) as f32;
        let c = self.canvas_cursor;
        let (x, y) = (Vec2::X * CELL * n, Vec2::Y * CELL * n);
        let mut follow = true;
        let new = match k {
            Key::Char('h') | Key::Left | Key::Backspace => c - x,
            Key::Char('l') | Key::Right | Key::Char(' ') => c + x,
            Key::Char('k') | Key::Up => c - y,
            Key::Char('j') | Key::Down => c + y,
            Key::Char('H') => c - x * CELL_JUMP,
            Key::Char('L') => c + x * CELL_JUMP,
            Key::Char('K') => c - y * CELL_JUMP,
            Key::Char('J') => c + y * CELL_JUMP,
            Key::Char('0') => Vec2::new(0.0, c.y),
            Key::Ctrl('d') | Key::Ctrl('u') | Key::Ctrl('f') | Key::Ctrl('b') | Key::PageDown | Key::PageUp => {
                let h = self.canvas_view.size.y / self.canvas_view.zoom;
                let by = match k {
                    Key::Ctrl('d') => h / 2.0,
                    Key::Ctrl('u') => -h / 2.0,
                    Key::Ctrl('f') | Key::PageDown => h * 0.9,
                    _ => -h * 0.9,
                };
                self.scroll_canvas_with_cursor(by * n);
                follow = false;
                self.canvas_cursor
            }
            Key::Ctrl('e') | Key::Ctrl('y') => {
                let by = 3.0 * CELL.y * self.canvas_view.zoom * n;
                self.canvas_view.scroll(Vec2::new(0.0, if k == Key::Ctrl('e') { -by } else { by }));
                self.keep_canvas_cursor_on_screen();
                follow = false;
                self.canvas_cursor
            }
            _ => return false,
        };
        self.count = None;
        self.canvas_cursor = new;
        if follow {
            self.follow_canvas_cursor();
        }
        true
    }

    fn canvas_prefixed(&mut self, p: &str, k: Key, fx: &mut Vec<Effect>) {
        let n = self.count.unwrap_or(1) as f32;
        let place = |e: &mut Self, f: f32| {
            let y = e.canvas_cursor_world().center().y;
            e.canvas_view.place(y, f);
        };
        match (p, k) {
            ("g", Key::Char('c')) => self.toggle_canvas(),
            ("z", Key::Char('z')) => place(self, 0.5),
            ("z", Key::Char('t')) | ("z", Key::Enter) => place(self, 0.15),
            ("z", Key::Char('b')) => place(self, 0.85),
            ("z", Key::Char('p')) => match self.canvas_item_at_cursor() {
                Some(i) => self.fit_canvas(self.canvas[i].bounds()),
                None => self.fail("nothing here"),
            },
            ("z", Key::Char('P')) => match self.canvas.iter().map(Item::bounds).reduce(union) {
                Some(r) => self.fit_canvas(r),
                None => self.fail("nothing on the canvas"),
            },
            ("z", Key::Char(c @ ('h' | 'l' | 'H' | 'L'))) => {
                let by = match c {
                    'h' | 'l' => 3.0 * 12.0 * self.canvas_view.zoom * n,
                    _ => self.canvas_view.size.x / 2.0,
                };
                self.canvas_view.scroll(Vec2::new(if c.eq_ignore_ascii_case(&'h') { -by } else { by }, 0.0));
                self.keep_canvas_cursor_on_screen();
            }
            ("^W", k) if self.window_key(k, fx) => {}
            ("]", Key::Char('a')) => (0..n as usize).for_each(|_| self.jump_item(true)),
            ("[", Key::Char('a')) => (0..n as usize).for_each(|_| self.jump_item(false)),
            ("d", Key::Char('d')) => self.delete_at_canvas_cursor(),
            ("c", Key::Char(c)) => match swatch_by_key(c) {
                Some(i) => self.recolor_at_canvas_cursor(i),
                None => self.fail(format!("no color '{c}'")),
            },
            ("\"", Key::Char(c)) => match swatch_by_key(c) {
                Some(i) => {
                    self.color = i;
                    self.message = format!("color: {}", PALETTE[i].name);
                }
                None => self.fail(format!("no color '{c}'")),
            },
            ("Z", Key::Char('Z')) => self.write_close(fx),
            ("Z", Key::Char('Q')) => self.quit(self.current, true, fx),
            _ => {}
        }
    }

    /// The cell the cursor is on, in canvas units.
    fn cursor_cell(&self) -> Rect {
        Rect { min: self.canvas_cursor, max: self.canvas_cursor + CELL }
    }

    /// The item on top of those at the cursor's cell.
    fn canvas_item_at_cursor(&self) -> Option<usize> {
        let cell = self.cursor_cell();
        self.canvas.iter().rposition(|it| it.touches(cell))
    }

    /// Fits `r`, in canvas units, on screen, and the cursor onto it.
    fn fit_canvas(&mut self, r: Rect) {
        let v = &mut self.canvas_view;
        let room = (v.size - 2.0 * SCROLL_OFF).max(Vec2::ONE);
        v.zoom = (room / r.size().max(Vec2::ONE)).min_element().clamp(crate::view::MIN_ZOOM, crate::view::MAX_ZOOM);
        v.center = v.canvas_to_world(r.center());
        self.keep_canvas_cursor_on_screen();
    }

    /// Goes to the next or previous item from the cursor, from the top
    /// down and from the left on, onto the cell of its top-left corner.
    fn jump_item(&mut self, forward: bool) {
        let key = |p: Vec2| (p.y, p.x);
        let mut cells: Vec<Vec2> = self.canvas.iter().map(|it| (it.bounds().min / CELL).floor() * CELL).collect();
        cells.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
        let c = key(self.canvas_cursor);
        let target = if forward {
            cells.iter().find(|&&p| key(p) > c).or(cells.first())
        } else {
            cells.iter().rev().find(|&&p| key(p) < c).or(cells.last())
        };
        match target {
            Some(&p) => {
                self.canvas_cursor = p;
                self.follow_canvas_cursor();
            }
            None => {
                self.message = "nothing on the canvas".into();
                self.refused += 1;
            }
        }
    }

    fn delete_at_canvas_cursor(&mut self) {
        let Some(i) = self.canvas_item_at_cursor() else { return self.fail("nothing here") };
        self.snapshot();
        let gone = self.canvas.remove(i);
        self.message = format!("deleted {}", name(&gone));
        self.changed();
    }

    /// Gives the item at the cursor the ink of swatch `i`.
    fn recolor_at_canvas_cursor(&mut self, i: usize) {
        let Some(j) = self.canvas_item_at_cursor() else { return self.fail("nothing here") };
        let ink = PALETTE[i].ink;
        let Item::Text { color, .. } = &self.canvas[j];
        // No step to undo when nothing changes.
        if *color != ink {
            self.snapshot();
            let Item::Text { color, .. } = &mut self.canvas[j];
            *color = ink;
            self.changed();
        }
        self.message = format!("{} {}", name(&self.canvas[j]), PALETTE[i].name);
    }

    /// Edits the text at the cursor, or starts writing new text there.
    fn start_canvas_insert(&mut self) {
        let text = self.canvas_item_at_cursor().filter(|&i| matches!(self.canvas[i], Item::Text { .. }));
        self.line.clear();
        self.canvas_insert = Some(match text {
            Some(i) => {
                let Item::Text { at, text, .. } = &self.canvas[i];
                self.line = text.clone();
                (*at, Some(i))
            }
            None => (self.canvas_cursor, None),
        });
        self.mode = Mode::Insert;
        self.follow_canvas_insert();
    }

    /// The size and color of the text being written on the canvas.
    fn canvas_insert_style(&self) -> (f32, [f32; 3]) {
        match self.canvas_insert.and_then(|(_, i)| i).map(|i| &self.canvas[i]) {
            Some(Item::Text { size, color, .. }) => (*size, *color),
            None => (TEXT_SIZE, PALETTE[self.color].ink),
        }
    }

    /// Shows the text being written on the canvas, and if not all of it
    /// fits, its last line, which is typed on.
    pub(super) fn follow_canvas_insert(&mut self) {
        let Some((at, _)) = self.canvas_insert else { return };
        let size = self.canvas_insert_style().0;
        let r = text_rect(at, &self.written(), size);
        let v = &mut self.canvas_view;
        let world = |v: &View, r: Rect| Rect::from_corners(v.canvas_to_world(r.min), v.canvas_to_world(r.max));
        let margin = SCROLL_OFF * v.zoom;
        v.ensure_visible(world(v, r), margin);
        let last = Rect { min: Vec2::new(r.min.x, r.max.y - LINE_HEIGHT * size), max: r.max };
        v.ensure_visible(world(v, last), margin);
    }

    /// The text being written on the canvas, beside which the input
    /// method offers what it may compose: what it covers, and where
    /// across it the text composed starts, on the row it starts on, in
    /// canvas units.
    pub fn canvas_composing(&self) -> Option<(Rect, f32)> {
        let (at, _) = self.canvas_insert?;
        let size = self.canvas_insert_style().0;
        let row = self.line.rsplit('\n').next().unwrap_or_default();
        Some((text_rect(at, &self.written(), size), at.x + ui_width(row) * size))
    }

    pub(super) fn finish_canvas_insert(&mut self) {
        self.mode = Mode::Normal;
        let text = std::mem::take(&mut self.line).trim_end().to_owned();
        let Some((at, editing)) = self.canvas_insert.take() else { return };
        match editing {
            Some(i) if text.is_empty() => {
                self.snapshot();
                self.canvas.remove(i);
            }
            // No step to undo when nothing changes.
            Some(i) if matches!(&self.canvas[i], Item::Text { text: t, .. } if *t == text) => {}
            Some(i) => {
                self.snapshot();
                let Item::Text { text: t, .. } = &mut self.canvas[i];
                *t = text;
            }
            None if text.is_empty() => {}
            None => {
                self.snapshot();
                self.canvas.push(Item::Text { at, text, size: TEXT_SIZE, color: PALETTE[self.color].ink });
            }
        }
        self.changed();
    }

    /// Takes the item at the cursor to move it.
    fn start_move(&mut self) {
        let Some(i) = self.canvas_item_at_cursor() else { return self.fail("nothing here") };
        self.moving = Some((i, self.canvas[i].clone()));
        self.mode = Mode::Move;
    }

    pub(super) fn move_key(&mut self, k: Key) {
        let Some(i) = self.moving.as_ref().map(|m| m.0) else {
            self.mode = Mode::Normal;
            return;
        };
        if self.count_digit(k) {
            return;
        }
        let n = self.count.take().unwrap_or(1) as f32;
        let (x, y) = (Vec2::X * CELL * n, Vec2::Y * CELL * n);
        let by = match k {
            Key::Char('h') | Key::Left => -x,
            Key::Char('l') | Key::Right => x,
            Key::Char('k') | Key::Up => -y,
            Key::Char('j') | Key::Down => y,
            Key::Char('H') => -x * CELL_JUMP,
            Key::Char('L') => x * CELL_JUMP,
            Key::Char('K') => -y * CELL_JUMP,
            Key::Char('J') => y * CELL_JUMP,
            Key::Char(c @ ('+' | '=' | '-')) => {
                let f = 1.1f32.powf(if c == '-' { -n } else { n });
                self.canvas[i] = self.canvas[i].scaled(f);
                self.follow_moving();
                self.changed();
                return;
            }
            Key::Enter | Key::Esc | Key::Ctrl('c') => return self.finish_move(),
            _ => return self.fail("move it (h j k l), or drop it (Enter)"),
        };
        self.canvas[i] = self.canvas[i].moved(by);
        self.canvas_cursor += by;
        self.follow_moving();
        self.changed();
    }

    /// Shows what is moved, and the cursor with it.
    fn follow_moving(&mut self) {
        let Some(i) = self.moving.as_ref().map(|m| m.0) else { return };
        let v = &self.canvas_view;
        let b = self.canvas[i].bounds();
        let r = Rect::from_corners(v.canvas_to_world(b.min), v.canvas_to_world(b.max));
        let margin = SCROLL_OFF * v.zoom;
        self.canvas_view.ensure_visible(r, margin);
        self.follow_canvas_cursor();
    }

    /// Leaves what is moved where it is, one step to undo.
    fn finish_move(&mut self) {
        self.mode = Mode::Normal;
        let Some((i, was)) = self.moving.take() else { return };
        if self.canvas[i] != was {
            let mut before = self.canvas.clone();
            before[i] = was;
            self.undo.push((self.annots.clone(), before));
            self.redo.clear();
        }
        self.changed();
    }

    /// What to draw over the canvas in a window looking as `view` does,
    /// with its cursor on the cell at `cursor`, as seen as `drawn`,
    /// blurred back to `trail`; points are in canvas units.
    pub(super) fn canvas_shapes(&self, view: &View, cursor: Vec2, current: bool, drawn: Drawn, trail: Drawn) -> Vec<Shape> {
        let mut out = Vec::new();
        let world = |r: Rect| Rect::from_corners(view.canvas_to_world(r.min), view.canvas_to_world(r.max));
        let shows = |r: Rect| view.shows_rect_from(world(r), drawn, trail);
        let editing = self.canvas_insert.and_then(|(_, i)| i);
        for (i, it) in self.canvas.iter().enumerate() {
            if Some(i) == editing || !shows(it.bounds()) {
                continue;
            }
            match it {
                Item::Text { at, text, size, color } => {
                    out.push(Shape::Text { page: 0, at: *at, text: text.clone(), underline: 0..0, size: *size, color: *color, z: 2.0 });
                }
            }
        }
        if let Some((at, _)) = self.canvas_insert.filter(|_| current) {
            let (size, color) = self.canvas_insert_style();
            // What is composed underlined, and the text cursor after it.
            let mut text = self.written();
            let underline = self.line.len()..text.len();
            text.push('|');
            out.push(Shape::Text { page: 0, at, text, underline, size, color, z: 3.0 });
        }
        // What keys act on: the item at the cursor, or the one moved.
        let cell = Rect { min: cursor, max: cursor + CELL };
        let target = match self.mode {
            Mode::Normal if current => self.canvas.iter().rposition(|it| it.touches(cell)),
            Mode::Move if current => self.moving.as_ref().map(|m| m.0),
            _ => None,
        };
        if let Some(b) = target.map(|i| self.canvas[i].bounds()) {
            let quad = Quad { ul: b.min, ur: Vec2::new(b.max.x, b.min.y), ll: Vec2::new(b.min.x, b.max.y), lr: b.max };
            out.push(Shape::Outline { page: 0, quad, color: AT_CURSOR, z: 4.0 });
        }
        out
    }
}

/// What an item is called in messages.
fn name(it: &Item) -> &'static str {
    match it {
        Item::Text { .. } => "text",
    }
}

/// The least rect that holds `a` and `b`.
fn union(a: Rect, b: Rect) -> Rect {
    Rect { min: a.min.min(b.min), max: a.max.max(b.max) }
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;

    fn on_canvas() -> Editor {
        let mut e = editor();
        keys(&mut e, "gc");
        assert!(e.on_canvas);
        e
    }

    #[test]
    fn gc_shows_the_canvas_and_the_pages_again_where_they_were() {
        let mut e = editor();
        keys(&mut e, "2w");
        let (cursor, center) = (e.cursor, e.view.center);
        keys(&mut e, "gc");
        assert!(e.on_canvas);
        assert_eq!(e.window_ruler(0), format!("canvas  {:.0}%", e.view.zoom * 100.0));
        assert_eq!(e.cursor_corners().unwrap()[0], e.canvas_view.canvas_to_world(Vec2::ZERO));
        keys(&mut e, "jjl");
        keys(&mut e, ":canvas\n");
        assert!(!e.on_canvas);
        assert_eq!((e.cursor, e.view.center), (cursor, center));
        // And the canvas is where it was left.
        keys(&mut e, ":can\n");
        assert_eq!(e.canvas_cursor, Vec2::new(CELL.x, 2.0 * CELL.y));
    }

    #[test]
    fn the_cursor_moves_by_cells_anywhere() {
        let mut e = on_canvas();
        keys(&mut e, "3h2k");
        assert_eq!(e.canvas_cursor, -Vec2::new(3.0, 2.0) * CELL);
        keys(&mut e, "J0");
        assert_eq!(e.canvas_cursor, Vec2::new(0.0, 6.0) * CELL);
        // Far off, the view follows it.
        keys(&mut e, "100L");
        assert!(e.canvas_view.viewport().contains(e.canvas_cursor_world().center()));
        assert_eq!(e.refused, 0);
    }

    #[test]
    fn scrolls_move_the_cursor_with_the_view_by_whole_lines() {
        let mut e = on_canvas();
        let at = |e: &Editor| e.canvas_cursor_world().center() - e.canvas_view.center;
        let before = at(&e);
        e.key(Key::Ctrl('d'));
        assert!(e.canvas_cursor.y > 0.0 && (e.canvas_cursor.y / CELL.y).fract() == 0.0);
        assert!((at(&e) - before).length() < 1e-3, "{:?} {:?}", at(&e), before);
        e.key(Key::Ctrl('u'));
        assert_eq!(e.canvas_cursor, Vec2::ZERO);
        // ^E leaves the cursor on screen.
        for _ in 0..30 {
            e.key(Key::Ctrl('e'));
        }
        assert!(e.canvas_view.viewport().contains(e.canvas_cursor_world().center()));
        assert_eq!((e.canvas_cursor / CELL).fract(), Vec2::ZERO);
    }

    #[test]
    fn zooms_keep_the_cursor_where_it_is_on_screen() {
        let mut e = on_canvas();
        keys(&mut e, "5j5l");
        let on_screen = |e: &Editor| e.canvas_cursor_world().center() - e.canvas_view.center;
        let before = on_screen(&e);
        let zoom = e.canvas_view.zoom;
        keys(&mut e, "++");
        assert!(e.canvas_view.zoom > zoom);
        assert!((on_screen(&e) - before).length() < 1e-2);
        keys(&mut e, ":zoom 50\n");
        assert!((e.canvas_view.zoom - 0.5).abs() < 1e-4);
        // The pages keep their own.
        assert_eq!(e.view.zoom, zoom);
    }

    #[test]
    fn windows_split_off_show_the_canvas_and_go_back_to_the_pages_on_their_own() {
        let mut e = on_canvas();
        keys(&mut e, ":vs\n");
        assert!(e.window_on_canvas(0) && e.window_on_canvas(1));
        keys(&mut e, "gc");
        assert!(!e.window_on_canvas(e.current_window()));
        assert!(e.window_on_canvas(1 - e.current_window()));
        assert!(e.window_ruler(1 - e.current_window()).starts_with("canvas"));
        // ^W l goes to the canvas beside.
        e.key(Key::Ctrl('w'));
        keys(&mut e, "l");
        assert!(e.on_canvas);
    }

    #[test]
    fn going_to_a_page_shows_the_pages() {
        let mut e = on_canvas();
        keys(&mut e, ":2\n");
        assert!(!e.on_canvas);
        assert_eq!(e.cursor.page, 1);
    }

    #[test]
    fn searches_are_refused_on_the_canvas() {
        let mut e = on_canvas();
        keys(&mut e, "/");
        assert_eq!(e.mode, Mode::Normal);
        assert_eq!(e.refused, 1);
    }

    fn text_of(it: &Item) -> &str {
        let Item::Text { text, .. } = it;
        text
    }

    #[test]
    fn text_is_written_at_the_cursor_and_edited_there() {
        let mut e = on_canvas();
        keys(&mut e, "3j2lihello\nworld\x1b");
        assert_eq!(e.mode, Mode::Normal);
        assert_eq!(e.canvas.len(), 1);
        let Item::Text { at, text, size, color } = &e.canvas[0];
        assert_eq!((*at, text.as_str(), *size), (Vec2::new(2.0, 3.0) * CELL, "hello\nworld", TEXT_SIZE));
        assert_eq!(*color, PALETTE[e.color].ink);
        // On its second line, i edits it.
        keys(&mut e, "jlli!\x1b");
        assert_eq!(text_of(&e.canvas[0]), "hello\nworld!");
        // Left as it was, it leaves nothing to undo; emptied, it goes.
        let steps = e.undo.len();
        keys(&mut e, "i\x1b");
        assert_eq!(e.undo.len(), steps);
        keys(&mut e, "i");
        e.line.clear();
        keys(&mut e, "\x1b");
        assert!(e.canvas.is_empty());
        keys(&mut e, "u");
        assert_eq!(text_of(&e.canvas[0]), "hello\nworld!");
        // Nothing typed, nothing written.
        keys(&mut e, "10ji\x1b");
        assert_eq!(e.canvas.len(), 1);
    }

    #[test]
    fn text_being_written_shows_what_is_composed_and_stays_on_screen() {
        let mut e = on_canvas();
        keys(&mut e, "ia");
        e.compose("bc");
        let shapes = e.window_shapes(0, Drawn::still(e.canvas_view.center), Drawn::still(e.canvas_view.center));
        let Some(Shape::Text { text, underline, .. }) = shapes.iter().find(|s| matches!(s, Shape::Text { .. })) else { panic!() };
        assert_eq!((text.as_str(), underline.clone()), ("abc|", 1..3));
        let (rect, x) = e.canvas_composing().unwrap();
        assert!((x - (rect.min.x + ui_width("a") * TEXT_SIZE)).abs() < 1e-4);
        // Line after line, down past the bottom of the window.
        for _ in 0..40 {
            keys(&mut e, "\n");
        }
        let (rect, _) = e.canvas_composing().unwrap();
        let bottom = e.canvas_view.canvas_to_world(Vec2::new(0.0, rect.max.y)).y;
        assert!(e.canvas_view.viewport().min.y <= bottom);
        // The cursor is the text's own while it is written.
        assert_eq!(e.cursor_corners(), None);
    }

    #[test]
    fn items_are_deleted_recolored_and_moved_at_the_cursor() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1b");
        keys(&mut e, "cg");
        let Item::Text { color, .. } = &e.canvas[0];
        assert_eq!(*color, PALETTE[1].ink);
        assert_eq!(e.message, "text green");
        // Moved by cells, and grown, in one step to undo.
        let steps = e.undo.len();
        keys(&mut e, "m2jl+\n");
        assert_eq!(e.mode, Mode::Normal);
        assert_eq!(e.undo.len(), steps + 1);
        let Item::Text { at, size, .. } = &e.canvas[0];
        assert_eq!(*at, Vec2::new(1.0, 2.0) * CELL);
        assert!(*size > TEXT_SIZE);
        // The cursor went with it, so it is still at it.
        assert_eq!(e.canvas_cursor, *at);
        keys(&mut e, "u");
        let Item::Text { at, size, .. } = &e.canvas[0];
        assert_eq!((*at, *size), (Vec2::ZERO, TEXT_SIZE));
        // Taken and dropped where it was, nothing to undo.
        keys(&mut e, "gg");
        e.canvas_cursor = Vec2::ZERO;
        let steps = e.undo.len();
        keys(&mut e, "m\x1b");
        assert_eq!(e.undo.len(), steps);
        keys(&mut e, "x");
        assert!(e.canvas.is_empty());
        assert_eq!(e.message, "deleted text");
        // Nothing there.
        let before = e.refused;
        keys(&mut e, "x");
        keys(&mut e, "m");
        keys(&mut e, "cr");
        assert_eq!(e.refused, before + 3);
        assert_eq!(e.mode, Mode::Normal);
    }

    #[test]
    fn annotation_jumps_go_from_item_to_item_top_down() {
        let mut e = on_canvas();
        for at in [Vec2::new(10.0, 10.0), Vec2::new(-30.0, 2.0), Vec2::new(0.0, 0.0)] {
            e.canvas.push(Item::Text { at: at * CELL, text: "x".into(), size: TEXT_SIZE, color: [0.0; 3] });
        }
        keys(&mut e, "]a");
        assert_eq!(e.canvas_cursor, Vec2::new(-30.0, 2.0) * CELL);
        keys(&mut e, "]a");
        assert_eq!(e.canvas_cursor, Vec2::new(10.0, 10.0) * CELL);
        keys(&mut e, "]a");
        assert_eq!(e.canvas_cursor, Vec2::ZERO);
        keys(&mut e, "2[a");
        assert_eq!(e.canvas_cursor, Vec2::new(-30.0, 2.0) * CELL);
        assert!(e.canvas_view.viewport().contains(e.canvas_cursor_world().center()));
        // zP fits them all.
        keys(&mut e, "zP");
        for it in &e.canvas {
            let b = it.bounds();
            let v = e.canvas_view.viewport();
            assert!(v.contains(e.canvas_view.canvas_to_world(b.min)) && v.contains(e.canvas_view.canvas_to_world(b.max)));
        }
    }

    #[test]
    fn undo_and_clear_take_the_canvas_with_the_annotations() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1b");
        keys(&mut e, "gc");
        keys(&mut e, "vs");
        assert_eq!((e.annots.len(), e.canvas.len()), (1, 1));
        keys(&mut e, ":clear\n");
        assert_eq!((e.annots.len(), e.canvas.len()), (0, 0));
        keys(&mut e, "u");
        assert_eq!((e.annots.len(), e.canvas.len()), (1, 1));
        keys(&mut e, "uu");
        assert_eq!((e.annots.len(), e.canvas.len()), (0, 0));
        e.key(Key::Ctrl('r'));
        assert_eq!((e.annots.len(), e.canvas.len()), (0, 1));
    }

    #[test]
    fn the_canvas_is_written_with_the_annotations() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1b");
        assert!(e.dirty());
        assert!(keys(&mut e, ":q\n").is_empty());
        assert_eq!(keys(&mut e, ":wq\n"), [Effect::Save]);
        assert_eq!(e.saved(Ok((Vec::new(), e.canvas.clone()))), [Effect::Quit]);
        assert_eq!(e.message, "written: the canvas");
        assert!(!e.dirty());
        keys(&mut e, "gcvs");
        e.saved(Ok((e.annots.clone(), e.canvas.clone())));
        assert_eq!(e.message, "written: 1 annotation and the canvas");
    }

    #[test]
    fn windows_resized_keep_the_top_left_of_the_canvas() {
        let mut e = on_canvas();
        let corner = |e: &Editor| {
            let vp = e.canvas_view.viewport();
            e.canvas_view.canvas_at(Vec2::new(vp.min.x, vp.max.y))
        };
        let before = corner(&e);
        e.resize_window(0, Vec2::new(1600.0, 976.0));
        assert!((corner(&e) - before).length() < 1e-3);
        e.resize_window(0, Vec2::new(400.0, 300.0));
        assert!((corner(&e) - before).length() < 1e-3);
        // And the cursor stays on screen as it moves away from the corner.
        let center = e.canvas_view.center;
        keys(&mut e, "lj");
        assert_eq!(e.canvas_view.center, center);
    }
}
