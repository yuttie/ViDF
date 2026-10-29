//! The canvas as a window shows it in place of the pages. Its cursor is on
//! a cell of a grid as wide as the canvas, and keys move it and the view
//! as they move the cursor on the pages.

use super::*;
use crate::canvas::CELL;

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

    /// Keeps the cursor on screen in a window of `size`, as it is in a
    /// window of pages, if it was on screen.
    pub(super) fn resize_canvas(&mut self, size: Vec2) {
        if self.canvas_view.size == size {
            return;
        }
        let shown = self.canvas_view.viewport().contains(self.canvas_cursor_world().center());
        self.canvas_view.size = size;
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
            Key::Char(c @ ('g' | 'z' | '"' | 'Z')) => {
                self.pending.push(c);
                return;
            }
            Key::Ctrl('w') => {
                self.pending.push_str("^W");
                return;
            }
            Key::Char('+') | Key::Char('=') => self.zoom_canvas(1.1f32.powi(n)),
            Key::Char('-') => self.zoom_canvas(1.1f32.powi(-n)),
            Key::Ctrl('g') => self.message = "canvas".into(),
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
            ("z", Key::Char(c @ ('h' | 'l' | 'H' | 'L'))) => {
                let by = match c {
                    'h' | 'l' => 3.0 * 12.0 * self.canvas_view.zoom * n,
                    _ => self.canvas_view.size.x / 2.0,
                };
                self.canvas_view.scroll(Vec2::new(if c.eq_ignore_ascii_case(&'h') { -by } else { by }, 0.0));
                self.keep_canvas_cursor_on_screen();
            }
            ("^W", k) if self.window_key(k, fx) => {}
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

    /// What to draw over the canvas in a window looking as `view` does,
    /// with its cursor on the cell at `cursor`, as seen as `drawn`,
    /// blurred back to `trail`; points are in canvas units.
    pub(super) fn canvas_shapes(&self, _view: &View, _cursor: Vec2, _current: bool, _drawn: Drawn, _trail: Drawn) -> Vec<Shape> {
        Vec::new()
    }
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
}
