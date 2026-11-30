//! The canvas as a window shows it in place of the pages. Its cursor is on
//! a cell of a grid as wide as the canvas, and keys move it and the view
//! as they move the cursor on the pages. The pointer draws on it.

use super::*;
use crate::canvas::{simplify, text_rect, CELL, INK_WIDTH, TEXT_SIZE};

/// The item at the cursor, outlined so that what keys act on is seen.
const AT_CURSOR: [f32; 4] = [0.25, 0.45, 1.0, 0.6];
/// The edge of a clip, as of paper cut out and laid on the canvas.
const CLIP_EDGE: [f32; 4] = [0.0, 0.0, 0.0, 0.2];
/// How far the pointer moves before a line drawn takes another point,
/// and how far a line drawn may be left from where it went, and how far
/// from the pointer an eraser takes lines, in logical pixels.
const INK_STEP: f32 = 1.0;
const INK_TOLERANCE: f32 = 0.25;
const ERASER_REACH: f32 = 4.0;

/// What the pointer does on the canvas while pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Draws a line by hand.
    Pen,
    /// Takes the lines drawn by hand that it sweeps.
    Eraser,
    /// Moves what it is pressed on.
    Hand,
}

/// What the pointer is doing on the canvas.
#[derive(Clone, Debug)]
pub(super) enum Gesture {
    /// Drawing a line through these points.
    Draw(Vec<Vec2>),
    /// Erasing on from where the pointer was, and whether a step to undo
    /// is taken yet.
    Erase { last: Vec2, step: bool },
    /// Moving item `i` from where the pointer was, and how it was.
    Move { i: usize, last: Vec2, was: Item },
}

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
        self.canvas_cursor = on_grid(self.canvas_cursor + Vec2::Y * by);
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
            Key::Char('p') => self.put_clip(),
            Key::Ctrl('q') => self.fail("clip from the pages (gc), and put it here (p)"),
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
        self.canvas_cursor = on_grid(new);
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

    /// The item on top of those at the cursor's cell.
    fn canvas_item_at_cursor(&self) -> Option<usize> {
        let cell = on_cell(self.canvas_cursor);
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
    /// down and from the left on, onto the cell of its top-left corner,
    /// or for a line, which may be far from the corner of all it covers,
    /// of its top.
    fn jump_item(&mut self, forward: bool) {
        let key = |p: Vec2| (p.y, p.x);
        let top = |it: &Item| match it {
            Item::Ink { points, .. } => points.iter().copied().min_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x))),
            _ => None,
        };
        let mut cells: Vec<Vec2> = self.canvas.iter().map(|it| cell_of(top(it).unwrap_or(it.bounds().min))).collect();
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
        let mut it = self.canvas[j].clone();
        let Some(color) = it.color_mut() else { return self.fail(format!("{} has no color", name(&it))) };
        *color = ink;
        // No step to undo when nothing changes.
        if it != self.canvas[j] {
            self.snapshot();
            self.canvas[j] = it;
            self.changed();
        }
        self.message = format!("{} {}", name(&self.canvas[j]), PALETTE[i].name);
    }

    /// Edits the text at the cursor, under whatever else is there, or
    /// starts writing new text there.
    fn start_canvas_insert(&mut self) {
        let cell = on_cell(self.canvas_cursor);
        let text = self.canvas.iter().rposition(|it| matches!(it, Item::Text { .. }) && it.touches(cell));
        self.line.clear();
        self.canvas_insert = Some(match text.map(|i| (i, &self.canvas[i])) {
            Some((i, Item::Text { at, text, .. })) => {
                self.line = text.clone();
                (*at, Some(i))
            }
            _ => (self.canvas_cursor, None),
        });
        self.mode = Mode::Insert;
        self.follow_canvas_insert();
    }

    /// The size and color of the text being written on the canvas.
    fn canvas_insert_style(&self) -> (f32, [f32; 3]) {
        match self.canvas_insert.and_then(|(_, i)| i).map(|i| &self.canvas[i]) {
            Some(Item::Text { size, color, .. }) => (*size, *color),
            _ => (TEXT_SIZE, PALETTE[self.color].ink),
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
                if let Item::Text { text: t, .. } = &mut self.canvas[i] {
                    *t = text;
                }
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
        self.moving = Some((i, self.canvas[i].clone(), false));
        self.mode = Mode::Move;
    }

    /// Puts the area clipped last at the cursor, at the size it is on its
    /// page, and takes it to move into place.
    fn put_clip(&mut self) {
        let Some((page, rect)) = self.clip else { return self.fail("nothing clipped (^Q on the pages)") };
        self.snapshot();
        let clip = Item::Clip { page, rect, at: self.canvas_cursor, scale: 1.0 };
        self.canvas.push(clip.clone());
        self.moving = Some((self.canvas.len() - 1, clip, true));
        self.mode = Mode::Move;
        self.follow_moving();
        self.changed();
    }

    /// The bounds of `page`.
    fn page_bounds(&self, page: usize) -> Rect {
        let info = &self.view.pages[page];
        Rect { min: info.origin, max: info.origin + info.size }
    }

    /// Starts marking an area of the page to clip from the cell of the
    /// glyph at the cursor, or with no text there, the cell at the top left
    /// of what is on screen of the page.
    pub(super) fn start_clip(&mut self) {
        if self.view.pages.is_empty() {
            return self.fail("no page to clip");
        }
        let page = self.page();
        let bounds = self.page_bounds(page);
        let glyph = self.text.glyph(self.cursor).filter(|_| self.cursor.page == page).map(|g| g.quad.bbox().min);
        let corner = glyph.unwrap_or_else(|| {
            let vp = self.view.viewport();
            Rect::from_corners(self.view.to_page(page, vp.min), self.view.to_page(page, vp.max)).min
        });
        let at = corner.min(bounds.max - super::CELL).max(bounds.min);
        self.placing = Some(Placing { page, anchor: None, at, size: super::CELL, mark: Some(at) });
        self.mode = Mode::Clip;
        self.follow_placing();
    }

    /// Clips `r` of `page`, as far as the page goes, for `p` to put; with
    /// none of the page there, refuses, leaving the area or selection.
    pub(super) fn clip_area(&mut self, page: usize, r: Rect) {
        let bounds = self.page_bounds(page);
        let r = Rect { min: r.min.max(bounds.min), max: r.max.min(bounds.max) };
        if !r.min.cmplt(r.max).all() {
            return self.fail("nothing of the page there to clip");
        }
        self.clip = Some((page, r));
        self.placing = None;
        self.mode = Mode::Normal;
        self.message = "clipped: p puts it on the canvas (gc)".into();
    }

    pub(super) fn clip_key(&mut self, k: Key) {
        let Some(mut p) = self.placing else {
            self.mode = Mode::Normal;
            return;
        };
        let hint = "size the area (h j k l), or clip it (y)";
        let gg = !self.pending.is_empty();
        if gg {
            self.pending.clear();
            if k != Key::Char('g') {
                self.count = None;
                // Esc drops the command begun, and leaves the area.
                if !matches!(k, Key::Esc | Key::Ctrl('c')) {
                    self.fail(hint);
                }
                return;
            }
        } else if self.count_digit(k) {
            return;
        }
        let n = self.count.take().unwrap_or(1) as f32;
        let bounds = self.page_bounds(p.page);
        let to = match k {
            _ if let Some(to) = grid_motion(k, p.at, super::CELL, bounds, n, gg) => to,
            Key::Char('g') => {
                self.pending.push('g');
                return;
            }
            Key::Char('o') => p.mark.replace(p.at).unwrap_or(p.at),
            Key::Char('y') | Key::Enter => return self.clip_area(p.page, p.rect()),
            Key::Esc | Key::Ctrl('c') => {
                self.placing = None;
                self.mode = Mode::Normal;
                return;
            }
            _ => return self.fail(hint),
        };
        p.at = to.min(bounds.max - super::CELL).max(bounds.min);
        self.placing = Some(p);
        self.follow_placing();
        self.changed();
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
                let sized = self.canvas[i].scaled(f);
                if sized == self.canvas[i] {
                    return self.fail(if c == '-' { "as small as it goes" } else { "as large as it goes" });
                }
                self.canvas[i] = sized;
                self.follow_moving();
                self.changed();
                return;
            }
            Key::Enter | Key::Esc | Key::Ctrl('c') => return self.finish_move(),
            _ => return self.fail("move it (h j k l), or drop it (Enter)"),
        };
        self.canvas[i] = self.canvas[i].moved(by);
        self.canvas_cursor = on_grid(self.canvas_cursor + by);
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
    pub(super) fn finish_move(&mut self) {
        self.mode = Mode::Normal;
        let Some((i, was, stepped)) = self.moving.take() else { return };
        if !stepped && self.canvas[i] != was {
            let mut before = self.canvas.clone();
            before[i] = was;
            self.undo.push(self.annots.clone(), before);
            self.redo.clear();
        }
        self.changed();
    }

    /// Starts what `tool` does with the pointer pressed at `at` on window
    /// `i`'s canvas, which becomes the current window, and says whether
    /// it does anything: text being written or something moved by keys is
    /// left first, and it does nothing in other modes, as on the command
    /// line.
    pub fn press(&mut self, i: usize, tool: Tool, at: Vec2) -> bool {
        if !self.window_on_canvas(i) {
            return false;
        }
        match self.mode {
            Mode::Insert => self.finish_insert(),
            Mode::Move => self.finish_move(),
            Mode::Normal => {}
            _ => return false,
        }
        self.go_to_window(i);
        (self.pending, self.count) = (String::new(), None);
        self.message.clear();
        let pointer = Rect::from_center_size(at, Vec2::splat(ERASER_REACH / self.canvas_view.zoom));
        self.gesture = match tool {
            Tool::Pen => Some(Gesture::Draw(vec![at])),
            Tool::Eraser => {
                let mut erase = Gesture::Erase { last: at, step: false };
                self.erase(&mut erase, at);
                Some(erase)
            }
            Tool::Hand => match self.canvas.iter().rposition(|it| it.touches(pointer)) {
                Some(i) => Some(Gesture::Move { i, last: at, was: self.canvas[i].clone() }),
                None => {
                    self.fail("nothing here to move");
                    None
                }
            },
        };
        self.changed();
        self.gesture.is_some()
    }

    /// Goes on with what the pointer does, now at `at`.
    pub fn drag(&mut self, at: Vec2) {
        let step = INK_STEP / self.canvas_view.zoom;
        match self.gesture.take() {
            Some(Gesture::Draw(mut points)) => {
                if points.last().is_none_or(|&p| (p - at).length() >= step) {
                    points.push(at);
                }
                self.gesture = Some(Gesture::Draw(points));
            }
            Some(mut erase @ Gesture::Erase { .. }) => {
                self.erase(&mut erase, at);
                self.gesture = Some(erase);
            }
            Some(Gesture::Move { i, last, was }) => {
                self.canvas[i] = self.canvas[i].moved(at - last);
                self.gesture = Some(Gesture::Move { i, last: at, was });
            }
            None => {}
        }
        self.changed();
    }

    /// Takes the lines the eraser sweeps on its way to `at`.
    fn erase(&mut self, gesture: &mut Gesture, at: Vec2) {
        let Gesture::Erase { last, step } = gesture else { return };
        let reach = ERASER_REACH / self.canvas_view.zoom;
        if self.canvas.iter().any(|it| it.erased_by(*last, at, reach)) {
            if !std::mem::replace(step, true) {
                self.snapshot();
            }
            self.canvas.retain(|it| !it.erased_by(*last, at, reach));
        }
        *last = at;
    }

    /// Ends what the pointer does as it is let go: a line drawn is kept,
    /// and each line drawn, erasing and move is a step to undo.
    pub fn release(&mut self) {
        match self.gesture.take() {
            Some(Gesture::Draw(points)) => {
                let points = simplify(&points, INK_TOLERANCE / self.canvas_view.zoom);
                self.snapshot();
                let color = PALETTE[self.color].ink;
                self.canvas.push(Item::Ink { points: points.into(), width: INK_WIDTH, color });
            }
            Some(Gesture::Move { i, was, .. }) if self.canvas[i] != was => {
                let mut before = self.canvas.clone();
                before[i] = was;
                self.undo.push(self.annots.clone(), before);
                self.redo.clear();
            }
            _ => {}
        }
        self.changed();
    }

    /// Scrolls window `i`'s canvas by `by` logical pixels, as the content
    /// is dragged, the cursor kept on screen.
    pub fn pan_canvas(&mut self, i: usize, by: Vec2) {
        let keep = self.keeps_cursor_on_screen(i);
        self.with_window(i, |e| {
            e.canvas_view.scroll(Vec2::new(-by.x, by.y));
            if keep {
                e.keep_canvas_cursor_on_screen();
            }
            e.changed();
        });
    }

    /// Zooms window `i`'s canvas by `factor`, keeping `at` where it is on
    /// screen, the cursor kept on screen.
    pub fn zoom_canvas_at(&mut self, i: usize, factor: f32, at: Vec2) {
        let keep = self.keeps_cursor_on_screen(i);
        self.with_window(i, |e| {
            e.canvas_view.zoom_canvas_about(factor, at);
            if keep {
                e.keep_canvas_cursor_on_screen();
            }
            e.changed();
        });
    }

    /// Whether window `i`'s cursor is kept on screen as the pointer moves
    /// its canvas: not while it is on what keys move, which it goes with.
    fn keeps_cursor_on_screen(&self, i: usize) -> bool {
        i != self.current || self.mode != Mode::Move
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
                Item::Ink { points, width, color: [r, g, b] } => {
                    out.push(Shape::Path { page: 0, points: points.clone(), width: *width, color: [*r, *g, *b, 1.0], z: 2.0 });
                }
                Item::Clip { page, rect, scale, .. } => {
                    let b = it.bounds();
                    out.push(Shape::Image { page: 0, of: *page, source: *rect, scale: *scale, rect: b, z: 2.0 });
                    out.push(Shape::Outline { page: 0, quad: quad_of(b), color: CLIP_EDGE, z: 2.0 });
                }
            }
        }
        // The line being drawn, in every window that shows the canvas.
        if let Some(Gesture::Draw(points)) = &self.gesture {
            let [r, g, b] = PALETTE[self.color].ink;
            out.push(Shape::Path { page: 0, points: points.as_slice().into(), width: INK_WIDTH, color: [r, g, b, 1.0], z: 3.0 });
        }
        // In every window, as the item it replaces is left out of each.
        if let Some((at, _)) = self.canvas_insert {
            let (size, color) = self.canvas_insert_style();
            // What is composed underlined, and the text cursor after it.
            let mut text = self.written();
            let underline = self.line.len()..text.len();
            text.push('|');
            out.push(Shape::Text { page: 0, at, text, underline, size, color, z: 3.0 });
        }
        // What keys act on: the item at the cursor, or the one moved.
        let cell = on_cell(cursor);
        let target = match self.mode {
            Mode::Normal if current => self.canvas.iter().rposition(|it| it.touches(cell)),
            Mode::Move if current => self.moving.as_ref().map(|m| m.0),
            _ => None,
        };
        if let Some(b) = target.map(|i| self.canvas[i].bounds()) {
            out.push(Shape::Outline { page: 0, quad: quad_of(b), color: AT_CURSOR, z: 4.0 });
        }
        out
    }
}

/// The corner of the cell nearest `p`, so that the cursor stays on the
/// grid as it moves by cells, each a fraction of a unit off as f32 holds
/// it.
fn on_grid(p: Vec2) -> Vec2 {
    (p / CELL).round() * CELL
}

/// The corner of the cell `p` is in, or of the one whose corner it is
/// within a rounding error of.
fn cell_of(p: Vec2) -> Vec2 {
    (p / CELL + 1e-3).floor() * CELL
}

/// Where what is on the cell at `corner` is, for keys to find it: a
/// little inside the cell, as what only meets its edge, as text written
/// on the cell beside it does, is not on it.
fn on_cell(corner: Vec2) -> Rect {
    let inset = CELL * 0.01;
    Rect { min: corner + inset, max: corner + CELL - inset }
}

/// What an item is called in messages.
fn name(it: &Item) -> &'static str {
    match it {
        Item::Text { .. } => "text",
        Item::Ink { .. } => "line",
        Item::Clip { .. } => "clip",
    }
}

/// The corners of `r`.
fn quad_of(r: Rect) -> Quad {
    Quad { ul: r.min, ur: Vec2::new(r.max.x, r.min.y), ll: Vec2::new(r.min.x, r.max.y), lr: r.max }
}

/// The least rect that holds `a` and `b`.
fn union(a: Rect, b: Rect) -> Rect {
    Rect { min: a.min.min(b.min), max: a.max.max(b.max) }
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use crate::canvas::{decode, encode, MAX_GROWTH};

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
        let Item::Text { text, .. } = it else { panic!("{it:?}") };
        text
    }

    #[test]
    fn text_is_written_at_the_cursor_and_edited_there() {
        let mut e = on_canvas();
        keys(&mut e, "3j2lihello\nworld\x1b");
        assert_eq!(e.mode, Mode::Normal);
        assert_eq!(e.canvas.len(), 1);
        let Item::Text { at, text, size, color } = &e.canvas[0] else { panic!() };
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
    fn text_is_edited_under_a_line_drawn_over_it() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1b");
        stroke(&mut e, 0, Tool::Pen, &[(0.0, 5.0), (20.0, 5.0)]);
        keys(&mut e, "i!\x1b");
        assert_eq!(e.canvas.len(), 2);
        assert_eq!(text_of(&e.canvas[0]), "ab!");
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
    fn text_being_written_shows_in_every_window_on_the_canvas() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1b:vs\ni");
        for i in 0..2 {
            let view = e.window_canvas_view(i).clone();
            let shapes = e.window_shapes(i, Drawn::still(view.center), Drawn::still(view.center));
            let texts: Vec<&str> = shapes.iter().filter_map(|s| if let Shape::Text { text, .. } = s { Some(text.as_str()) } else { None }).collect();
            assert_eq!(texts, ["ab|"], "{i}");
        }
    }

    #[test]
    fn items_are_deleted_recolored_and_moved_at_the_cursor() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1b");
        keys(&mut e, "cg");
        let Item::Text { color, .. } = &e.canvas[0] else { panic!() };
        assert_eq!(*color, PALETTE[1].ink);
        assert_eq!(e.message, "text green");
        // Moved by cells, and grown, in one step to undo.
        let steps = e.undo.len();
        keys(&mut e, "m2jl+\n");
        assert_eq!(e.mode, Mode::Normal);
        assert_eq!(e.undo.len(), steps + 1);
        let Item::Text { at, size, .. } = &e.canvas[0] else { panic!() };
        assert_eq!(*at, Vec2::new(1.0, 2.0) * CELL);
        assert!(*size > TEXT_SIZE);
        // The cursor went with it, so it is still at it.
        assert_eq!(e.canvas_cursor, *at);
        keys(&mut e, "u");
        let Item::Text { at, size, .. } = &e.canvas[0] else { panic!() };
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
    fn items_sized_with_a_count_stay_as_large_or_small_as_can_be_written() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1bm999+");
        let Item::Text { size, .. } = &e.canvas[0] else { panic!() };
        assert_eq!(*size, TEXT_SIZE * MAX_GROWTH);
        // No further.
        assert_eq!(refused(&mut e, "+"), 1);
        assert_eq!(e.message, "as large as it goes");
        keys(&mut e, "\n");
        e.clip = Some((0, Rect { min: Vec2::ZERO, max: Vec2::new(100.0, 50.0) }));
        keys(&mut e, "100jp2000-\n");
        let Item::Clip { scale, .. } = &e.canvas[1] else { panic!() };
        assert_eq!(*scale, 1.0 / MAX_GROWTH);
        assert_eq!(decode(&encode(&e.canvas)), Ok(e.canvas.clone()));
    }

    #[test]
    fn items_on_the_cells_beside_the_cursor_are_not_at_it() {
        let mut e = on_canvas();
        keys(&mut e, "ihello\x1bjiworld\x1b");
        assert_eq!(e.canvas.iter().map(text_of).collect::<Vec<_>>(), ["hello", "world"]);
        // Nor what is beside it on the line, nor outlined there.
        keys(&mut e, "10jiab\x1bll");
        assert_eq!(refused(&mut e, "x"), 1);
        assert_eq!(e.canvas.len(), 3);
        let view = e.canvas_view.clone();
        let still = Drawn::still(view.center);
        let shapes = e.window_shapes(0, still, still);
        assert!(!shapes.iter().any(|s| matches!(s, Shape::Outline { color: AT_CURSOR, .. })));
        keys(&mut e, "h");
        let shapes = e.window_shapes(0, still, still);
        assert!(shapes.iter().any(|s| matches!(s, Shape::Outline { color: AT_CURSOR, .. })));
    }

    #[test]
    fn the_cursor_stays_on_the_grid_however_far_it_goes() {
        // A cell is 7.2 across, which no f32 is.
        let mut e = on_canvas();
        keys(&mut e, &"l".repeat(11));
        keys(&mut e, "iab\x1b5j]a");
        assert_eq!(e.canvas_cursor, Vec2::new(11.0 * CELL.x, 0.0));
        keys(&mut e, "x");
        assert!(e.canvas.is_empty());
        keys(&mut e, &"l".repeat(1000));
        assert_eq!(e.canvas_cursor.x, 1011.0 * CELL.x);
    }

    #[test]
    fn jumps_go_onto_lines_drawn() {
        let mut e = on_canvas();
        // As a / is drawn, from its top, and as a \ is.
        for line in [[(100.0, 30.0), (0.0, 130.0)], [(200.0, 200.0), (300.0, 300.0)]] {
            stroke(&mut e, 0, Tool::Pen, &line);
        }
        keys(&mut e, "]ax]ax");
        assert_eq!((e.canvas.len(), e.refused), (0, 0));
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
    fn clearing_says_what_goes() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1b:clear\n");
        assert_eq!(e.message, "cleared the canvas; :w restores the original PDF");
        keys(&mut e, "iab\x1bgcvs:clear\n");
        assert!(e.message.starts_with("cleared all annotations and the canvas;"), "{}", e.message);
        assert_eq!(refused(&mut e, ":clear\n"), 1);
        assert_eq!(e.message, "nothing to clear");
    }

    #[test]
    fn clearing_over_an_older_canvas_says_writing_empties_it() {
        let mut e = on_canvas();
        e.saved(Ok((Vec::new(), Vec::new())));
        assert_eq!(e.message, "written: original PDF restored");
        // As the original part of the file holds one, which a write with
        // nothing on the canvas covers.
        e.older_canvas = true;
        keys(&mut e, "gcvsgc:clear\n");
        assert_eq!(e.message, "cleared all annotations; :w writes the canvas empty");
        e.saved(Ok((Vec::new(), Vec::new())));
        assert_eq!(e.message, "written: an empty canvas over the older one");
    }

    #[test]
    fn undo_goes_back_through_each_change_kept_as_what_it_changed() {
        let mut e = on_canvas();
        let mut states = vec![Vec::new()];
        for y in [0.0, 30.0, 60.0, 90.0] {
            stroke(&mut e, 0, Tool::Pen, &[(0.0, y), (50.0, y)]);
            states.push(e.canvas.clone());
        }
        // Each line drawn is kept as none of the items, but the latest.
        let kept = |e: &Editor| e.undo.older.iter().map(|(_, patch)| patch.kept().len()).collect::<Vec<_>>();
        assert_eq!(kept(&e), [0, 0, 0]);
        // One taken from between the others, one recolored, then all.
        for k in ["2jx", "2jcr", ":clear\n"] {
            keys(&mut e, k);
            states.push(e.canvas.clone());
        }
        assert_eq!(states.iter().map(Vec::len).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 3, 3, 0]);
        // The delete and the recolor are each kept as the one item they
        // changed, as it was; what the clear emptied is kept whole, as the
        // latest.
        assert_eq!(kept(&e), [0, 0, 0, 0, 1, 1]);
        assert_eq!(e.undo.older[4].1.kept(), [&states[4][1]]);
        assert_eq!(e.undo.older[5].1.kept(), [&states[5][1]]);
        assert_eq!(e.undo.latest.as_ref().map(|(_, items)| items), Some(&states[6]));
        for state in states.iter().rev().skip(1) {
            keys(&mut e, "u");
            assert_eq!(&e.canvas, state);
        }
        assert_eq!(refused(&mut e, "u"), 1);
        for state in &states[1..] {
            e.key(Key::Ctrl('r'));
            assert_eq!(&e.canvas, state);
        }
    }

    #[test]
    fn the_canvas_is_written_with_the_annotations() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1b");
        assert!(e.dirty());
        assert!(keys(&mut e, ":q\n").is_empty());
        assert_eq!(e.message, "unsaved canvas (add ! to discard, or :wq)");
        assert!(!e.may_close());
        assert!(e.message.starts_with("unsaved canvas"));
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

    /// Draws through `points` with `tool` on window `i`.
    fn stroke(e: &mut Editor, i: usize, tool: Tool, points: &[(f32, f32)]) -> bool {
        let p = |&(x, y): &(f32, f32)| Vec2::new(x, y);
        if !e.press(i, tool, p(&points[0])) {
            return false;
        }
        for q in &points[1..] {
            e.drag(p(q));
        }
        e.release();
        true
    }

    #[test]
    fn the_pen_draws_lines_in_the_color_as_few_points_as_their_shape_needs() {
        let mut e = on_canvas();
        let line: Vec<(f32, f32)> = (0..=50).map(|i| (i as f32, 10.0)).chain([(50.0, 40.0)]).collect();
        assert!(stroke(&mut e, 0, Tool::Pen, &line));
        let Item::Ink { points, width, color } = &e.canvas[0] else { panic!() };
        assert_eq!(&points[..], [Vec2::new(0.0, 10.0), Vec2::new(50.0, 10.0), Vec2::new(50.0, 40.0)]);
        assert_eq!((*width, *color), (INK_WIDTH, PALETTE[e.color].ink));
        // A click draws a dot.
        keys(&mut e, "\"r");
        stroke(&mut e, 0, Tool::Pen, &[(100.0, 100.0)]);
        let Item::Ink { points, color, .. } = &e.canvas[1] else { panic!() };
        assert_eq!((points.len(), *color), (1, PALETTE[3].ink));
        // Each a step to undo.
        keys(&mut e, "u");
        assert_eq!(e.canvas.len(), 1);
    }

    #[test]
    fn lines_being_drawn_show_in_every_window_on_the_canvas() {
        let mut e = on_canvas();
        keys(&mut e, ":vs\n");
        e.press(0, Tool::Pen, Vec2::new(10.0, 10.0));
        e.drag(Vec2::new(30.0, 10.0));
        for i in 0..2 {
            let view = e.window_canvas_view(i).clone();
            let shapes = e.window_shapes(i, Drawn::still(view.center), Drawn::still(view.center));
            assert!(shapes.iter().any(|s| matches!(s, Shape::Path { points, .. } if points.len() == 2)), "{i}");
        }
        e.release();
        assert_eq!(e.canvas.len(), 1);
    }

    #[test]
    fn the_eraser_takes_the_lines_it_sweeps_in_one_step() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1b");
        for y in [10.0, 20.0, 60.0] {
            stroke(&mut e, 0, Tool::Pen, &[(0.0, y), (100.0, y)]);
        }
        let steps = e.undo.len();
        // Across the first two and over the text, but not the third.
        stroke(&mut e, 0, Tool::Eraser, &[(50.0, 0.0), (50.0, 30.0), (5.0, 5.0)]);
        assert_eq!(e.canvas.len(), 2);
        assert!(matches!(e.canvas[0], Item::Text { .. }));
        assert_eq!(e.undo.len(), steps + 1);
        // Nothing erased, nothing to undo.
        stroke(&mut e, 0, Tool::Eraser, &[(500.0, 500.0)]);
        assert_eq!(e.undo.len(), steps + 1);
        keys(&mut e, "u");
        assert_eq!(e.canvas.len(), 4);
    }

    #[test]
    fn the_hand_moves_what_it_is_pressed_on() {
        let mut e = on_canvas();
        stroke(&mut e, 0, Tool::Pen, &[(0.0, 10.0), (100.0, 10.0)]);
        let was = e.canvas[0].bounds();
        let steps = e.undo.len();
        assert!(stroke(&mut e, 0, Tool::Hand, &[(50.0, 10.0), (60.0, 20.0), (70.0, 40.0)]));
        assert_eq!(e.canvas[0].bounds().min, was.min + Vec2::new(20.0, 30.0));
        assert_eq!(e.undo.len(), steps + 1);
        // Pressed on nothing, it is refused.
        let before = e.refused;
        assert!(!stroke(&mut e, 0, Tool::Hand, &[(500.0, 500.0)]));
        assert_eq!(e.refused, before + 1);
    }

    #[test]
    fn the_pointer_takes_the_window_it_is_pressed_in_but_not_the_command_line() {
        let mut e = on_canvas();
        keys(&mut e, ":vs\n");
        let other = 1 - e.current_window();
        stroke(&mut e, other, Tool::Pen, &[(0.0, 0.0), (10.0, 0.0)]);
        assert_eq!(e.current_window(), other);
        // Text being written is written first.
        keys(&mut e, "iab");
        stroke(&mut e, other, Tool::Pen, &[(0.0, 50.0), (10.0, 50.0)]);
        assert_eq!((e.mode, e.canvas.len()), (Mode::Normal, 3));
        keys(&mut e, ":");
        assert!(!stroke(&mut e, other, Tool::Pen, &[(0.0, 0.0)]));
        assert_eq!(e.mode, Mode::Command);
        // Nor on a window of pages, which it leaves alone.
        keys(&mut e, "\x1bgc");
        let current = e.current_window();
        assert!(!stroke(&mut e, current, Tool::Pen, &[(0.0, 0.0)]));
        keys(&mut e, "gc");
        e.key(Key::Ctrl('w'));
        keys(&mut e, "wgc");
        let pages = e.current_window();
        e.key(Key::Ctrl('w'));
        keys(&mut e, "w");
        assert!(!stroke(&mut e, pages, Tool::Pen, &[(0.0, 0.0)]));
        assert_ne!(e.current_window(), pages);
    }

    #[test]
    fn the_wheel_and_a_pinch_scroll_and_zoom_any_window_on_the_canvas() {
        let mut e = on_canvas();
        keys(&mut e, ":vs\n");
        let other = 1 - e.current_window();
        let center = e.window_canvas_view(other).center;
        e.pan_canvas(other, Vec2::new(0.0, -100.0));
        assert_eq!(e.window_canvas_view(other).center, center - Vec2::new(0.0, 100.0));
        assert_ne!(e.current_window(), other);
        let at = Vec2::new(40.0, 40.0);
        let screen = |e: &Editor| e.window_canvas_view(other).canvas_to_world(at) - e.window_canvas_view(other).center;
        let before = screen(&e);
        e.zoom_canvas_at(other, 1.5, at);
        assert!((screen(&e) - before).length() < 1e-3);
    }

    #[test]
    fn the_wheel_leaves_the_cursor_on_what_keys_move() {
        let mut e = on_canvas();
        keys(&mut e, "iab\x1bm");
        e.pan_canvas(0, Vec2::new(0.0, -5000.0));
        e.zoom_canvas_at(0, 2.0, Vec2::new(1000.0, 1000.0));
        keys(&mut e, "l\n");
        let Item::Text { at, .. } = &e.canvas[0] else { panic!() };
        assert_eq!(*at, e.canvas_cursor);
        // Shown again as it moves.
        assert!(e.canvas_view.viewport().contains(e.canvas_cursor_world().center()));
    }

    #[test]
    fn areas_clipped_from_a_page_are_put_on_the_canvas_at_their_size() {
        let mut e = editor();
        // From the cursor's glyph, an area of cells.
        e.key(Key::Ctrl('q'));
        assert_eq!(e.mode, Mode::Clip);
        assert_eq!(e.cursor_quad(), None);
        keys(&mut e, "3l2j");
        let area = e.placing.unwrap().rect();
        assert_eq!(area.min, Vec2::new(50.0, 100.0));
        assert!((area.size() - super::super::CELL * Vec2::new(4.0, 3.0)).length() < 1e-3);
        keys(&mut e, "y");
        assert_eq!((e.mode, e.clip), (Mode::Normal, Some((0, area))));
        assert!(e.message.starts_with("clipped"));
        // Put at the cursor on the canvas, and taken to move into place,
        // in one step to undo.
        keys(&mut e, "gc3jp");
        assert_eq!(e.mode, Mode::Move);
        keys(&mut e, "l+\n");
        let Item::Clip { page, rect, at, scale } = &e.canvas[0] else { panic!() };
        assert_eq!((*page, *rect, *at), (0, area, Vec2::new(1.0, 3.0) * CELL));
        assert!((*scale - 1.1).abs() < 1e-5);
        keys(&mut e, "u");
        assert!(e.canvas.is_empty());
        // A clip has no color of its own.
        e.key(Key::Ctrl('r'));
        let before = e.refused;
        keys(&mut e, "cg");
        assert_eq!((e.refused, e.message.as_str()), (before + 1, "clip has no color"));
    }

    #[test]
    fn a_selection_is_clipped_with_what_it_covers() {
        let mut e = editor();
        keys(&mut e, "vj");
        e.key(Key::Ctrl('q'));
        assert_eq!(e.mode, Mode::Normal);
        let (page, area) = e.clip.unwrap();
        // The lines of "alpha beta gamma" down to "delta e".
        assert_eq!((page, area.min), (0, Vec2::new(50.0, 100.0)));
        assert!((area.max - Vec2::new(50.0 + 16.0 * 6.0, 122.0)).length() < 1e-3, "{area:?}");
        assert!(e.message.starts_with("clipped"));
        // Esc in an area being sized leaves nothing clipped.
        e.clip = None;
        e.key(Key::Ctrl('q'));
        keys(&mut e, "\x1b");
        assert_eq!((e.mode, e.clip), (Mode::Normal, None));
        keys(&mut e, "gcp");
        assert!(e.message.starts_with("nothing clipped"));
    }

    #[test]
    fn areas_clipped_stay_on_their_page() {
        let mut e = editor();
        e.key(Key::Ctrl('q'));
        keys(&mut e, "100H100K");
        assert_eq!(e.placing.unwrap().rect().min, Vec2::ZERO);
        keys(&mut e, "$G");
        let area = e.placing.unwrap().rect();
        assert_eq!(area.max, Vec2::new(600.0, 800.0));
        assert_eq!(area.min, Vec2::new(50.0, 100.0));
        keys(&mut e, "\n");
        assert_eq!(e.clip, Some((0, area)));
    }

    #[test]
    fn a_selection_beyond_the_page_is_not_clipped() {
        // Letters from 10 points before the right edge of the page on.
        let mut e = editor_with(&[("abcdefghij", 590.0, 100.0)]);
        keys(&mut e, "llv$");
        e.key(Key::Ctrl('q'));
        assert_eq!((e.clip, e.refused), (None, 1));
        assert!(matches!(e.mode, Mode::Visual { .. }));
        // Some of the page, and what is beyond it left out.
        keys(&mut e, "\x1b0v$");
        e.key(Key::Ctrl('q'));
        let (_, area) = e.clip.unwrap();
        assert_eq!((area.min.x, area.max.x), (590.0, 600.0));
    }

    #[test]
    fn nothing_is_clipped_from_a_pdf_of_no_pages() {
        let mut e = editor_pages(&[]);
        e.key(Key::Ctrl('q'));
        assert_eq!((e.mode, e.refused), (Mode::Normal, 1));
    }

    #[test]
    fn keys_end_what_the_pointer_is_doing_first() {
        let mut e = on_canvas();
        e.canvas.push(Item::Text { at: Vec2::ZERO, text: "ab".into(), size: TEXT_SIZE, color: [0.0; 3] });
        assert!(e.press(0, Tool::Hand, Vec2::new(2.0, 2.0)));
        e.drag(Vec2::new(5.0, 2.0));
        // The text moved is where the key leaves it, still at the cursor,
        // and the drag goes on with nothing.
        keys(&mut e, "x");
        assert!(e.canvas.is_empty());
        e.drag(Vec2::new(50.0, 2.0));
        e.release();
        keys(&mut e, "u");
        assert_eq!(e.canvas[0].bounds().min, Vec2::new(3.0, 0.0));
        // A line being drawn is kept as the key comes.
        e.press(0, Tool::Pen, Vec2::ZERO);
        e.drag(Vec2::new(30.0, 0.0));
        keys(&mut e, "gc");
        assert_eq!(e.canvas.len(), 2);
    }
}
