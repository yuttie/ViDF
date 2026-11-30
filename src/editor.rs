//! Modal, Vim-like editing state: keys in, cursor/annotation/view changes out.

use std::ops::Range;

use crate::geom::{Rect, Vec2};

use crate::canvas::Item;
use crate::annot::{leader_end, note_rect, wrap, CHAR_WIDTH, LINE_HEIGHT, swatch_by_key, swatch_by_name, ui_width, Annot, AnnotKind, NOTE_PADDING, NOTE_SIZE, PALETTE};
use crate::layout::Layout;
use crate::pdf::PageInfo;
use crate::split::Split;
use crate::text::{DocText, PageText, Pos, Quad};
use crate::view::{Drawn, View};

mod canvas;

pub use canvas::Tool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Esc,
    Enter,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Visual { line: bool },
    /// Placing a note before writing it.
    Place,
    Insert,
    Command,
    Search { forward: bool },
    /// Showing the overview of keys.
    Help,
    /// Typing letters to label their matches on screen, and then a
    /// label to go to its match, as with flash.nvim.
    Jump,
    /// Moving what is put on the canvas.
    Move,
    /// Marking an area of a page to clip for the canvas.
    Clip,
}

#[derive(Debug, PartialEq)]
pub enum Effect {
    Save,
    Quit,
    Yank(String),
    /// Asks for the clipboard's text, which comes back through `paste`.
    Paste,
}

pub enum Shape {
    /// Multiplied with the page under it, so that text stays as dark.
    Highlight { page: usize, quad: Quad, color: [f32; 3], z: f32 },
    Quad { page: usize, quad: Quad, color: [f32; 4], z: f32 },
    /// The edges of a quad, drawn the same width at any zoom.
    Outline { page: usize, quad: Quad, color: [f32; 4], z: f32 },
    Rect { page: usize, rect: Rect, color: [f32; 4], z: f32 },
    /// Drawn the same width at any zoom.
    Line { page: usize, from: Vec2, to: Vec2, color: [f32; 4], z: f32 },
    /// Text with the bytes `underline` underlined.
    Text { page: usize, at: Vec2, text: String, underline: Range<usize>, size: f32, color: [f32; 3], z: f32 },
    /// A line through `points`, `width` wide at the zoom, as a pen draws
    /// it; a dot if there is one point.
    Path { page: usize, points: std::sync::Arc<[Vec2]>, width: f32, color: [f32; 4], z: f32 },
    /// The area `source` of page `of` as rendered, `scale` units a point,
    /// over `rect`.
    Image { page: usize, of: usize, source: Rect, scale: f32, rect: Rect, z: f32 },
}

impl Shape {
    /// Where it is drawn among the others: over those of less z.
    pub fn z(&self) -> f32 {
        match self {
            Shape::Highlight { z, .. }
            | Shape::Quad { z, .. }
            | Shape::Outline { z, .. }
            | Shape::Rect { z, .. }
            | Shape::Line { z, .. }
            | Shape::Text { z, .. }
            | Shape::Path { z, .. }
            | Shape::Image { z, .. } => *z,
        }
    }
}

const SELECTION: [f32; 4] = [0.25, 0.45, 1.0, 0.3];
/// Drawn over everything else, as is the streak it leaves from glyph to
/// glyph.
pub const CURSOR: [f32; 4] = [0.95, 0.25, 0.1, 0.45];
/// Matches of the search are outlined, so that they do not pass for
/// highlights.
const MATCH: [f32; 4] = [0.9, 0.45, 0.0, 1.0];
const MATCH_FILL: [f32; 4] = [1.0, 0.6, 0.0, 0.15];
/// The match at the cursor, or the one found as a search is typed,
/// stands out, as with Neovim's CurSearch.
const CURRENT_MATCH_FILL: [f32; 4] = [1.0, 0.6, 0.0, 0.45];
const NOTE_BACKGROUND: [f32; 4] = [1.0, 1.0, 0.97, 1.0];
/// Letters labels are made of, those easiest to reach first, as
/// flash.nvim's.
const LABEL_KEYS: &str = "asdfghjklqwertyuiopzxcvbnm";
const LABEL_FILL: [f32; 4] = [0.85, 0.1, 0.55, 1.0];
const LABEL_INK: [f32; 3] = [1.0, 1.0, 1.0];
/// The size of labels on screen at any zoom, in logical pixels.
const LABEL_SIZE: f32 = 12.0;
/// Space between a note in the margin and the text, and between notes.
const NOTE_GAP: f32 = 4.0;
/// Space between a note in the margin and the edge of the page.
const NOTE_EDGE: f32 = 6.0;
/// A cell of the grid a note is placed on: a letter wide, a line high.
const CELL: Vec2 = Vec2::new(CHAR_WIDTH * NOTE_SIZE, LINE_HEIGHT * NOTE_SIZE);
/// Cells that H, J, K and L move a note by.
const CELL_JUMP: f32 = 8.0;
/// Width of the narrowest margin a note is placed in, in cells.
const MARGIN_CELLS: f32 = 6.0;
/// Width of a note placed below its glyph, in cells.
const BELOW_CELLS: f32 = 30.0;
/// The note being placed.
const PLACING: [f32; 4] = [0.25, 0.45, 1.0, 0.15];
const PLACING_EDGE: [f32; 4] = [0.25, 0.45, 1.0, 0.9];

/// A note being placed.
#[derive(Clone, Copy, Debug)]
struct Placing {
    page: usize,
    /// The point the note is about, if any.
    anchor: Option<Vec2>,
    /// Top-left corner of the box, or of the cell the cursor is on while
    /// an area is marked.
    at: Vec2,
    /// Size of the box, but while an area is marked.
    size: Vec2,
    /// Top-left corner of the cell an area is marked from.
    mark: Option<Vec2>,
}

impl Placing {
    fn rect(&self) -> Rect {
        match self.mark {
            None => Rect { min: self.at, max: self.at + self.size },
            Some(m) => Rect { min: m.min(self.at), max: m.max(self.at) + CELL },
        }
    }
}
/// Lines kept between the cursor and the edge of the viewport, in points.
const SCROLL_OFF: f32 = 36.0;
/// What a paste where text cannot go says.
const PASTE_HINT: &str = "paste into a note (i) or the command line (:)";
/// What it says while a note is placed, before it takes text.
const PLACE_PASTE_HINT: &str = "write the note here (Enter), then paste";
/// Least width or height of a window split off, in logical pixels, as
/// Vim refuses to split a window with no room for another.
const MIN_WINDOW: f32 = 80.0;

/// What a window has of its own, as a Vim window has its own view of the
/// buffer: where it looks and its cursor. The current window's are the
/// editor's own fields instead, and its place here is left stale.
#[derive(Clone, Default)]
struct Window {
    /// Never used for another window, so that the app can tell them apart.
    id: u64,
    view: View,
    cursor: Pos,
    sticky_x: Option<(Pos, f32)>,
    on_canvas: bool,
    canvas_view: View,
    canvas_cursor: Vec2,
}

#[derive(Default)]
pub struct Editor {
    pub text: DocText,
    pub view: View,
    pub annots: Vec<Annot>,
    saved: Vec<Annot>,
    /// What is put on the canvas, which windows share as they share the
    /// annotations.
    pub canvas: Vec<Item>,
    saved_canvas: Vec<Item>,
    /// Whether the original part of the PDF holds a canvas, as an older
    /// ViDF update leaves one, which restoring the original would show
    /// again: with nothing on the canvas, a write covers it with an empty
    /// one.
    pub older_canvas: bool,
    /// The annotations and the canvas before and after each change.
    undo: History,
    redo: History,
    pub cursor: Pos,
    /// Column kept by `j` and `k`, valid while the cursor stays where they
    /// left it.
    sticky_x: Option<(Pos, f32)>,
    /// Whether the window shows the canvas rather than the pages, where it
    /// looks on the canvas, and the top-left corner of the cell of the
    /// canvas its cursor is on. The pages are kept as they were.
    on_canvas: bool,
    canvas_view: View,
    canvas_cursor: Vec2,
    anchor: Pos,
    pub mode: Mode,
    pending: String,
    count: Option<usize>,
    /// Every window, numbered as `split` numbers them; none until a split,
    /// before which the only window is the current one.
    windows: Vec<Window>,
    split: Split,
    current: usize,
    /// The window ^W p goes back to.
    previous: Option<u64>,
    /// The id the next window split off takes.
    next_id: u64,
    pub line: String,
    placing: Option<Placing>,
    /// Note being typed in insert mode: its page, where it is, its width,
    /// and the point it is about, if any.
    insert: Option<(usize, Vec2, f32, Option<Vec2>)>,
    /// The annotation that the note being typed replaces.
    editing: Option<usize>,
    /// Text being typed on the canvas: its top-left corner, and the item
    /// that it replaces, if any.
    canvas_insert: Option<(Vec2, Option<usize>)>,
    /// What is moved on the canvas, how it was, and whether a step to
    /// undo is taken for it already, as for a clip just put there.
    moving: Option<(usize, Item, bool)>,
    /// The area of a page clipped last, which `p` puts on the canvas.
    clip: Option<(usize, Rect)>,
    /// What the pointer is doing on the canvas.
    gesture: Option<canvas::Gesture>,
    /// Whether the last click on the pages put the cursor on text there,
    /// for the pointer dragged from it to select from it.
    clicked_text: bool,
    /// What the input method composes for the command line or the note
    /// being written, shown after its text until it comes as keys or is
    /// dropped.
    preedit: String,
    pub color: usize,
    pub message: String,
    last_search: Option<(String, bool)>,
    /// The letter `f`, `F`, `t` or `T` looked for last, whether forward and
    /// whether till, for `;` and `,` to repeat; as in Vim, also one not found.
    last_find: Option<(char, bool, bool)>,
    /// Whether the matches of the last search are shown; `:noh` and ^L
    /// hide them until the next search.
    matches_shown: bool,
    /// Where the view was when the command line opened, and its zoom,
    /// to go back to when a search typed there is not taken.
    line_view: (Vec2, f32),
    /// Where the search being typed is searched from: the cursor, until
    /// ^G or ^T move on.
    line_from: Pos,
    /// The match of the search being typed, shown before it runs; none
    /// once the command line is left, as it is drawn in any mode.
    preview: Option<(Pos, Pos)>,
    quit_after_save: bool,
    /// First row of the overview of keys on screen.
    pub help_scroll: usize,
    /// The last first row, as the app last drew the overview; unknown
    /// until it is drawn.
    pub help_end: Option<usize>,
    /// The mode the command line was opened from, to go back to.
    line_back: Mode,
    jump: Jump,
    /// Bumped whenever what is drawn over the pages changes.
    pub generation: u64,
    /// Bumped once for each key refused, where Vim would ring the bell:
    /// a motion that goes nowhere or would select across a hidden page,
    /// or a key or command that ends in an error. Also for an error that
    /// comes otherwise, as when a write fails.
    pub refused: u64,
}

/// States to go back or forth to, as the annotations and the canvas
/// were, the latest last. Each state but the latest is kept as only the
/// annotations and items that differ from the one after it, as a change
/// touches few of what may be thousands, and each kept whole would take
/// room as the square of them: 5000 lines drawn took 580 MB, 3000
/// highlights 850 MB.
#[derive(Default)]
struct History {
    older: Vec<(Patch<Annot>, Patch<Item>)>,
    latest: Option<(Vec<Annot>, Vec<Item>)>,
}

impl History {
    fn push(&mut self, annots: Vec<Annot>, canvas: Vec<Item>) {
        if let Some((was, items)) = self.latest.take() {
            self.older.push((Patch::between(was, &annots), Patch::between(items, &canvas)));
        }
        self.latest = Some((annots, canvas));
    }

    fn pop(&mut self) -> Option<(Vec<Annot>, Vec<Item>)> {
        let (annots, canvas) = self.latest.take()?;
        self.latest = self.older.pop().map(|(was, items)| (was.undo(&annots), items.undo(&canvas)));
        Some((annots, canvas))
    }

    fn clear(&mut self) {
        *self = History::default();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.older.len() + usize::from(self.latest.is_some())
    }
}

/// What makes a list of those after a change, the annotations or the
/// items of a canvas: runs of what was, each in place of the `len` from
/// `at` on, the first first. A change may touch some far apart, as the
/// first and the last annotation recolored together, and what is between
/// them is in no run.
struct Patch<T> {
    runs: Vec<(usize, usize, Vec<T>)>,
}

impl<T: Clone + PartialEq> Patch<T> {
    /// What makes `was` of `now`.
    fn between(mut was: Vec<T>, now: &[T]) -> Patch<T> {
        let at = was.iter().zip(now).take_while(|(a, b)| a == b).count();
        let tail = was[at..].iter().rev().zip(now[at..].iter().rev()).take_while(|(a, b)| a == b).count();
        was.truncate(was.len() - tail);
        let now = &now[..now.len() - tail];
        let mut was = was.drain(at..).peekable();
        let (mut j, mut runs) = (at, Vec::<(usize, usize, Vec<T>)>::new());
        // What was and what is go on together while the same. Where they
        // differ, one of what was is gone if more of it is left, one of
        // what is has come if more of that is left, and else the one
        // replaces the other, as a change removes, adds or replaces some
        // and leaves the rest in order; for any other, more is kept, but
        // what was still comes back.
        while was.len() > 0 || j < now.len() {
            if j < now.len() && was.peek() == Some(&now[j]) {
                was.next();
                j += 1;
                continue;
            }
            let (gone, came) = (was.len() >= now.len() - j, was.len() <= now.len() - j);
            let item = if gone { was.next() } else { None };
            match runs.last_mut() {
                Some((at, len, items)) if *at + *len == j => {
                    *len += usize::from(came);
                    items.extend(item);
                }
                _ => runs.push((j, usize::from(came), item.into_iter().collect())),
            }
            j += usize::from(came);
        }
        Patch { runs }
    }

    /// `now` made back into what it was.
    fn undo(self, now: &[T]) -> Vec<T> {
        let mut was = Vec::with_capacity(now.len());
        let mut from = 0;
        for (at, len, items) in self.runs {
            was.extend_from_slice(&now[from..at]);
            was.extend(items);
            from = at + len;
        }
        was.extend_from_slice(&now[from..]);
        was
    }

    /// What it keeps of what was, in order.
    #[cfg(test)]
    fn kept(&self) -> Vec<&T> {
        self.runs.iter().flat_map(|(_, _, items)| items).collect()
    }
}

/// What `s` has typed, and the matches on screen it labels.
#[derive(Default)]
struct Jump {
    needle: String,
    /// Matches on screen, the nearest to the cursor first, with their
    /// labels, empty past as many as there are.
    targets: Vec<(String, Pos, Pos)>,
    /// The first letter of a label of two typed.
    prefix: Option<char>,
}

/// What puts annotation `index` under a glyph: being the glyph it is
/// about, or the glyph's centre being in one of its areas.
struct Hit {
    index: usize,
    about: Option<Pos>,
    areas: Vec<Rect>,
}

impl Default for Mode {
    fn default() -> Self {
        Mode::Normal
    }
}

impl Editor {
    pub fn open(&mut self, pages: Vec<PageInfo>, annots: Vec<Annot>, canvas: Vec<Item>, viewport: Vec2) {
        self.text.pages = vec![None; pages.len()];
        self.text.hidden.clear();
        self.view = View::new(pages, viewport);
        // At the zoom of the pages, so that what is clipped from them is
        // the size it was, and the cursor as far in as it is kept.
        let canvas_view = View::canvas(viewport, self.view.zoom, SCROLL_OFF);
        (self.on_canvas, self.canvas_view, self.canvas_cursor) = (false, canvas_view, Vec2::ZERO);
        (self.windows, self.split, self.current, self.previous) = (Vec::new(), Split::default(), 0, None);
        self.saved = annots.clone();
        self.annots = annots;
        self.saved_canvas = canvas.clone();
        self.canvas = canvas;
        self.changed();
    }

    pub fn set_text(&mut self, page: usize, text: PageText) {
        if let Some(slot) = self.text.pages.get_mut(page) {
            *slot = Some(text);
        }
        let cursor = self.cursor;
        // Put the cursor on the first text that is visible, in each window.
        for i in 0..self.window_count() {
            let current = i == self.current;
            self.with_window(i, |e| {
                if !e.text.is_valid(e.cursor)
                    && let Some(p) = e.text_from(e.view.current_page())
                {
                    e.cursor = p;
                    if current {
                        e.anchor = p;
                    }
                    e.changed();
                }
            });
        }
        // Matches may have come on screen with the text read since, or the
        // cursor their labels go by nearness to moved onto it; the text of
        // a page off screen, read as a PDF opens, changes neither.
        if self.mode == Mode::Jump && (self.view.shows(page) || self.cursor != cursor) {
            self.label_matches();
        }
        // A search being typed may find a nearer match in the text read since.
        if let Mode::Search { forward } = self.mode
            && self.text.search(self.line_from, &self.line, forward) != self.preview
        {
            self.preview_search();
            self.changed();
        }
    }

    pub fn dirty(&self) -> bool {
        self.annots != self.saved || self.canvas != self.saved_canvas
    }

    /// What has changed since it was written, as messages name it.
    fn unwritten(&self) -> &'static str {
        match (self.annots != self.saved, self.canvas != self.saved_canvas) {
            (true, true) => "annotations and canvas",
            (false, true) => "canvas",
            _ => "annotations",
        }
    }

    /// Whether the window may close when asked by something other than a
    /// command, such as the window manager.
    pub fn may_close(&mut self) -> bool {
        if self.dirty() {
            self.fail(format!("unsaved {} (:w to write, :q! to discard)", self.unwritten()));
        }
        !self.dirty()
    }

    /// Takes the outcome of an `Effect::Save`: the annotations and the
    /// canvas written, which may differ from the current ones by now.
    pub fn saved(&mut self, result: Result<(Vec<Annot>, Vec<Item>), String>) -> Vec<Effect> {
        let quit = std::mem::take(&mut self.quit_after_save);
        let (written, canvas) = match result {
            Ok(written) => written,
            Err(e) => {
                self.fail(format!("write failed: {e}"));
                return Vec::new();
            }
        };
        let n = written.len();
        self.message = match (n, canvas.is_empty()) {
            (0, true) if self.older_canvas => "written: an empty canvas over the older one".into(),
            (0, true) => "written: original PDF restored".into(),
            (0, false) => "written: the canvas".into(),
            _ => {
                let canvas = if canvas.is_empty() { "" } else { " and the canvas" };
                format!("written: {n} annotation{}{canvas}", if n == 1 { "" } else { "s" })
            }
        };
        self.saved = written;
        self.saved_canvas = canvas;
        if !quit {
            Vec::new()
        } else if self.dirty() {
            self.fail(format!("not quitting: {} changed while writing", self.unwritten()));
            Vec::new()
        } else {
            vec![Effect::Quit]
        }
    }

    fn changed(&mut self) {
        self.generation += 1;
    }

    /// Shows an error, refusing what led to it.
    pub fn fail(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.refused += 1;
    }

    fn snapshot(&mut self) {
        self.undo.push(self.annots.clone(), self.canvas.clone());
        self.redo.clear();
    }

    pub fn key(&mut self, k: Key) -> Vec<Effect> {
        // What the pointer is doing ends first, as a key may change what
        // it is doing it to.
        if self.gesture.is_some() {
            self.release();
        }
        let mut fx = Vec::new();
        let before = (self.cursor, self.mode, self.view.zoom, self.on_canvas, self.canvas_cursor, self.canvas_view.zoom);
        let refused = self.refused;
        // Where the view was, or for a search being typed, where it was as
        // the search began.
        let (center, zoom) = if matches!(self.mode, Mode::Search { .. }) { self.line_view } else { (self.view.center, self.view.zoom) };
        match self.mode {
            Mode::Normal if self.on_canvas => {
                self.message.clear();
                self.canvas_normal(k, &mut fx);
            }
            Mode::Normal => {
                self.message.clear();
                self.normal(k, &mut fx);
            }
            Mode::Visual { .. } => {
                self.message.clear();
                self.visual(k, &mut fx);
            }
            Mode::Place => {
                self.message.clear();
                self.place_key(k);
            }
            Mode::Insert => self.insert_key(k, &mut fx),
            Mode::Command | Mode::Search { .. } => self.line_key(k, &mut fx),
            Mode::Help => {
                self.message.clear();
                self.help_key(k);
            }
            Mode::Jump => self.jump_key(k, &mut fx),
            Mode::Move => {
                self.message.clear();
                self.move_key(k);
            }
            Mode::Clip => {
                self.message.clear();
                self.clip_key(k);
            }
        }
        // What is composed is for the mode it was composed in.
        if self.mode != before.1 {
            self.preedit.clear();
        }
        self.keep_selection_reading_on(before.0, center, zoom);
        // Once for the key, as when each of `3]a` finds no annotation.
        self.refused = self.refused.min(refused + 1);
        if (self.cursor, self.mode, self.view.zoom, self.on_canvas, self.canvas_cursor, self.canvas_view.zoom) != before {
            self.changed();
        }
        fx
    }

    /// Puts the cursor back at `cursor` and the view at `center` and
    /// `zoom`, refused, if the selection has come to reach across a hidden
    /// page: it is of text that reads on.
    fn keep_selection_reading_on(&mut self, cursor: Pos, center: Vec2, zoom: f32) {
        if self.selecting().is_none() {
            return;
        }
        let (a, b) = self.selection();
        if self.text.hidden_between(a, b) {
            self.cursor = cursor;
            self.message = "a page between is hidden".into();
            (self.view.center, self.view.zoom) = (center, zoom);
            self.view.scroll(Vec2::ZERO);
            self.refused += 1;
        }
    }

    fn cursor_x(&self) -> f32 {
        self.text.glyph(self.cursor).map_or(0.0, |g| g.quad.center().x)
    }

    fn glyph_world(&self, p: Pos) -> Option<Rect> {
        let g = self.text.glyph(p)?;
        Some(self.view.rect_to_world(p.page, g.quad.bbox()))
    }

    fn cursor_world(&self) -> Option<Rect> {
        self.glyph_world(self.cursor)
    }

    /// Scrolls as little as needed to show the glyph at `p`, with
    /// `SCROLL_OFF` around it.
    fn scroll_to(&mut self, p: Pos) {
        if let Some(r) = self.glyph_world(p) {
            let margin = SCROLL_OFF * self.view.zoom;
            self.view.ensure_visible(r, margin);
        }
    }

    fn follow_cursor(&mut self) {
        self.scroll_to(self.cursor);
    }

    /// Moves the cursor to the text on screen nearest to the given fraction
    /// of the viewport height, and says whether there was any. With no text
    /// on screen, such as on a scanned figure, the cursor stays where it is.
    fn cursor_to_screen(&mut self, fy: f32) -> bool {
        let v = self.view.viewport();
        let x = self.cursor_world().map_or(v.center().x, |r| r.center().x).clamp(v.min.x, v.max.x);
        let w = Vec2::new(x, v.max.y - v.height() * fy);
        let candidates = (0..self.view.pages.len()).filter(|&page| self.view.shows(page)).filter_map(|page| {
            let area = Rect::from_corners(self.view.to_page(page, v.min), self.view.to_page(page, v.max));
            let at = self.view.to_page(page, w);
            // On the lines down the screen, across it if any are.
            let down = Rect { min: Vec2::new(f32::MIN, area.min.y), max: Vec2::new(f32::MAX, area.max.y) };
            let p = self.text.nearest_in(page, at, area).or_else(|| self.text.nearest_in(page, at, down))?;
            let at = self.glyph_world(p)?.center();
            Some(((!v.contains(at), (at - w).length()), p))
        });
        // Text on screen first, as on pages beside one another the
        // nearest on a page may be off the side of the screen.
        let nearest = candidates.min_by(|a, b| a.0.0.cmp(&b.0.0).then(a.0.1.total_cmp(&b.0.1)));
        let Some((_, p)) = nearest else { return false };
        self.cursor = p;
        true
    }

    /// Scrolls by `by` world units and keeps the cursor at the same place on
    /// screen, like Vim's CTRL-D.
    fn scroll_with_cursor(&mut self, by: f32) {
        let v = self.view.viewport();
        let f = self.cursor_world().map(|r| (v.max.y - r.center().y) / v.height());
        self.view.scroll(Vec2::new(0.0, by));
        self.cursor_to_screen(f.filter(|f| (0.0..=1.0).contains(f)).unwrap_or(0.5));
    }

    /// Cursor motions shared by normal and visual mode.
    fn motion(&mut self, k: Key) -> bool {
        let t = &self.text;
        let n = self.count.unwrap_or(1);
        let repeat = |p: Pos, f: &dyn Fn(Pos) -> Pos| (0..n).fold(p, |p, _| f(p));
        let c = self.cursor;
        let before = (c, self.view.center, self.view.zoom);
        // Commands that put the cursor on screen leave the view alone.
        let mut follow = true;
        let new = match k {
            Key::Char('h') | Key::Left | Key::Backspace => repeat(c, &|p| t.char_back(p)),
            Key::Char('l') | Key::Right | Key::Char(' ') => repeat(c, &|p| t.char_fwd(p)),
            Key::Char('j') | Key::Down | Key::Char('k') | Key::Up => {
                let x = match self.sticky_x {
                    Some((p, x)) if p == c => x,
                    _ => self.cursor_x(),
                };
                let new = if matches!(k, Key::Char('j') | Key::Down) {
                    repeat(c, &|p| t.line_down(p, x))
                } else {
                    repeat(c, &|p| t.line_up(p, x))
                };
                self.sticky_x = Some((new, x));
                new
            }
            Key::Char('w') => repeat(c, &|p| t.word_fwd(p)),
            Key::Char('b') => repeat(c, &|p| t.word_back(p)),
            Key::Char('e') => repeat(c, &|p| t.word_end(p)),
            Key::Char('0') | Key::Char('^') => t.line_start(c),
            Key::Char('$') => t.line_end(c),
            Key::Char('}') => repeat(c, &|p| t.block_fwd(p)),
            Key::Char('{') => repeat(c, &|p| t.block_back(p)),
            Key::Char('G') => match self.count {
                Some(page) => self.goto_page(page.saturating_sub(1)),
                None => t.last_until(usize::MAX).unwrap_or(c),
            },
            Key::Char('J') | Key::Char('K') => {
                let n = if k == Key::Char('J') { n as isize } else { -(n as isize) };
                let page = self.view.laid_out_from(self.page(), n);
                let p = self.goto_page(page);
                self.view.show_page(page);
                p
            }
            Key::Ctrl('d') | Key::Ctrl('u') | Key::Ctrl('f') | Key::Ctrl('b') | Key::PageDown | Key::PageUp => {
                let h = self.view.size.y;
                let by = match k {
                    Key::Ctrl('d') => -h / 2.0,
                    Key::Ctrl('u') => h / 2.0,
                    Key::Ctrl('f') | Key::PageDown => -h * 0.9,
                    _ => h * 0.9,
                };
                self.scroll_with_cursor(by * n as f32);
                follow = false;
                self.cursor
            }
            Key::Ctrl('e') | Key::Ctrl('y') => {
                let by = 3.0 * 12.0 * self.view.zoom * n as f32;
                self.view.scroll(Vec2::new(0.0, if k == Key::Ctrl('e') { -by } else { by }));
                self.keep_cursor_on_screen();
                follow = false;
                self.cursor
            }
            Key::Char('H') | Key::Char('M') | Key::Char('L') => {
                let f = match k {
                    Key::Char('H') => 0.1,
                    Key::Char('M') => 0.5,
                    _ => 0.9,
                };
                if !self.cursor_to_screen(f) {
                    self.refused += 1;
                }
                follow = false;
                self.cursor
            }
            Key::Char(';') | Key::Char(',') => {
                match self.last_find {
                    Some((ch, fwd, till)) => self.find_char(ch, fwd == (k == Key::Char(';')), till, true),
                    None => {
                        self.count = None;
                        self.refused += 1;
                    }
                }
                return true;
            }
            Key::Char('n') | Key::Char('N') => {
                let Some((needle, fwd)) = self.last_search.clone() else {
                    self.message = "no previous search".into();
                    self.count = None;
                    self.refused += 1;
                    return true;
                };
                self.search(&needle, fwd == (k == Key::Char('n')));
                self.cursor
            }
            _ => return false,
        };
        self.count = None;
        self.cursor = new;
        if follow {
            self.follow_cursor();
        }
        // Those that go to text, as `0` and `G` do, may be at it already,
        // where there is any; H, M, L, n and N are refused finding none.
        let to_place = match k {
            Key::Char('0' | '^' | '$' | 'G') => self.text.is_valid(self.cursor),
            Key::Char('H' | 'M' | 'L' | 'n' | 'N') => true,
            _ => false,
        };
        if !to_place && (self.cursor, self.view.center, self.view.zoom) == before {
            self.refused += 1;
        }
        true
    }

    /// Goes to the letter `ch` on the line, as `f`, `F`, `t` and `T` do,
    /// or refused, with none there.
    fn find_char(&mut self, ch: char, forward: bool, till: bool, again: bool) {
        let n = self.count.take().unwrap_or(1);
        match self.text.find_in_line(self.cursor, ch, forward, till, again, n) {
            Some(p) => {
                self.cursor = p;
                self.follow_cursor();
            }
            None => self.refused += 1,
        }
    }

    /// The first glyph on `page` or after it, or once the text of those
    /// is all read and there is none, the last before it.
    fn text_from(&self, page: usize) -> Option<Pos> {
        // From the end, which is read last.
        let read = self.text.pages.get(page..).is_some_and(|after| after.iter().rev().all(Option::is_some));
        self.text.first_from(page).or_else(|| self.text.last_until(page).filter(|_| read))
    }

    /// The first glyph on `page` or after it.
    fn goto_page(&self, page: usize) -> Pos {
        self.text.first_from(page).or_else(|| self.text.last_until(page)).unwrap_or(self.cursor)
    }

    fn search(&mut self, needle: &str, forward: bool) {
        let found = self.text.search(self.cursor, needle, forward);
        self.go_to_match(needle, found);
    }

    /// Ends a search at the match found, or refused, with none.
    fn go_to_match(&mut self, needle: &str, found: Option<(Pos, Pos)>) {
        self.matches_shown = true;
        self.changed();
        match found {
            Some((a, _)) => {
                self.cursor = a;
                self.message = format!("/{needle}");
            }
            None => {
                self.message = format!("pattern not found: {needle}");
                self.refused += 1;
            }
        }
    }

    /// Shows the first match of the search being typed, as Vim's
    /// 'incsearch' does, scrolling to it from where the view was.
    fn preview_search(&mut self) {
        let Mode::Search { forward } = self.mode else { return };
        self.restore_view();
        self.preview = self.text.search(self.line_from, &self.line, forward);
        self.show_preview();
    }

    /// Moves the match shown to the next or previous one, as ^G and ^T do
    /// in Vim; typing on searches from there.
    fn step_preview(&mut self, next: bool) {
        let (Mode::Search { forward }, Some((a, _))) = (self.mode, self.preview) else { return };
        let Some(m) = self.text.search(a, &self.line, next) else { return };
        // From the glyph before it as the search goes, past hidden pages
        // and around the ends, so that typing on finds it again while it
        // still matches.
        let t = &self.text;
        let before = if forward {
            let back = || m.0.page.checked_sub(1).and_then(|p| t.last_until(p));
            t.prev(m.0).map(|(p, _)| p).or_else(back).or_else(|| t.last_until(usize::MAX))
        } else {
            t.next(m.0).map(|(p, _)| p).or_else(|| t.first_from(m.0.page + 1)).or_else(|| t.first_from(0))
        };
        self.line_from = before.unwrap_or(m.0);
        self.preview = Some(m);
        self.show_preview();
    }

    /// Puts the view back where it was when the command line opened,
    /// kept on the document should the window have changed size since.
    fn restore_view(&mut self) {
        (self.view.center, self.view.zoom) = self.line_view;
        self.view.scroll(Vec2::ZERO);
    }

    fn show_preview(&mut self) {
        if let Some((a, _)) = self.preview {
            self.scroll_to(a);
        }
    }

    /// Hides the matches of the search until the next one.
    fn hide_matches(&mut self) {
        self.matches_shown = false;
        self.changed();
    }

    /// Adds a typed digit to the count; `0` alone is a motion.
    fn count_digit(&mut self, k: Key) -> bool {
        let Key::Char(d @ '0'..='9') = k else { return false };
        if d == '0' && self.count.is_none() {
            return false;
        }
        let v = self.count.unwrap_or(0).saturating_mul(10).saturating_add(d as usize - '0' as usize);
        self.count = Some(v.min(100_000));
        true
    }

    fn normal(&mut self, k: Key, fx: &mut Vec<Effect>) {
        if !self.pending.is_empty() {
            let p = std::mem::take(&mut self.pending);
            self.prefixed(&p, k, fx);
            self.count = None;
            return;
        }
        if self.count_digit(k) {
            return;
        }
        if self.motion(k) || self.view_key(k) {
            return;
        }
        match k {
            Key::Char(c @ ('g' | 'z' | ']' | '[' | '"' | 'c' | 'a' | 'd' | 'Z' | 'f' | 'F' | 't' | 'T')) => {
                self.pending.push(c);
                return;
            }
            Key::Ctrl('w') => {
                self.pending.push_str("^W");
                return;
            }
            Key::Char('v') => self.enter_visual(false),
            Key::Char('V') => self.enter_visual(true),
            Key::Char('i') => self.start_insert(),
            Key::Ctrl('q') => self.start_clip(),
            Key::Char('s') => {
                self.jump = Jump::default();
                self.mode = Mode::Jump;
            }
            Key::Char('x') => self.delete_at_cursor(),
            Key::Char('u') => self.undo(),
            Key::Ctrl('r') => self.redo(),
            Key::Char(':') => self.start_line(Mode::Command),
            // Not after ^W, where it splits the window.
            Key::Ctrl('v') => self.fail(PASTE_HINT),
            Key::Char('/') => self.start_line(Mode::Search { forward: true }),
            Key::Char('?') => self.start_line(Mode::Search { forward: false }),
            Key::Esc => {}
            _ => {}
        }
        self.count = None;
    }

    /// Keys other than motions shared by normal and visual mode.
    fn view_key(&mut self, k: Key) -> bool {
        let n = self.count.unwrap_or(1) as i32;
        match k {
            Key::Char('+') | Key::Char('=') => self.zoom(1.1f32.powi(n)),
            Key::Char('-') => self.zoom(1.1f32.powi(-n)),
            Key::Ctrl('g') => self.message = self.info(),
            // As Neovim maps it by default.
            Key::Ctrl('l') => self.hide_matches(),
            _ => return false,
        }
        self.count = None;
        true
    }

    fn prefixed(&mut self, p: &str, k: Key, fx: &mut Vec<Effect>) {
        let n = self.count.unwrap_or(1);
        match (p, k) {
            ("g", Key::Char('g')) => {
                let page = self.count.map_or(0, |c| c.saturating_sub(1));
                self.count = None;
                self.cursor = self.goto_page(page);
                self.view.show_page(self.view.nearest_laid_out(page.min(self.view.pages.len().saturating_sub(1))));
                self.follow_cursor();
            }
            ("g", Key::Char('c')) => self.toggle_canvas(),
            ("z", Key::Char('z')) => self.place_cursor(0.5),
            ("z", Key::Char('t')) | ("z", Key::Enter) => self.place_cursor(0.15),
            ("z", Key::Char('b')) => self.place_cursor(0.85),
            ("z", Key::Char('w')) => {
                self.view.fit_width(self.page());
                self.follow_cursor();
            }
            ("z", Key::Char('W')) => {
                self.view.fit_layout_width();
                self.follow_cursor();
            }
            ("z", Key::Char('p')) => self.view.fit_page(self.page()),
            ("z", Key::Char('P')) => {
                self.view.fit_layout();
                self.follow_cursor();
            }
            ("z", Key::Char(c @ ('h' | 'l' | 'H' | 'L'))) => {
                let before = (self.cursor, self.view.center);
                let by = match c {
                    'h' | 'l' => 3.0 * 12.0 * self.view.zoom * n as f32,
                    _ => self.view.size.x / 2.0,
                };
                self.view.scroll(Vec2::new(if c.eq_ignore_ascii_case(&'h') { -by } else { by }, 0.0));
                self.keep_cursor_on_screen();
                // At the edge, as ^E and ^Y are.
                if (self.cursor, self.view.center) == before {
                    self.refused += 1;
                }
            }
            ("^W", k) if self.window_key(k, fx) => {}
            ("]", Key::Char('a')) => (0..n).for_each(|_| self.jump_annot(true)),
            ("[", Key::Char('a')) => (0..n).for_each(|_| self.jump_annot(false)),
            ("\"", Key::Char(c)) => match swatch_by_key(c) {
                Some(i) => {
                    self.color = i;
                    self.message = format!("color: {}", PALETTE[i].name);
                }
                None => self.fail(format!("no color '{c}'")),
            },
            ("c", Key::Char(c)) => match swatch_by_key(c) {
                Some(i) => {
                    let hit = match self.selecting() {
                        Some(_) => {
                            let (a, b) = self.selection();
                            self.mode = Mode::Normal;
                            self.annots_touching(a, b)
                        }
                        None => self.annots_at(self.cursor).into_iter().take(1).collect(),
                    };
                    self.recolor(hit, i);
                }
                None => self.fail(format!("no color '{c}'")),
            },
            // The color is for this highlight alone, as c's is for what it
            // recolors. With no selection, the key is refused, not run as a
            // command of its own, such as b back a word.
            ("a", Key::Char(_)) if self.selecting().is_none() => self.fail("highlight a selection (v)"),
            ("a", Key::Char(c)) => match swatch_by_key(c) {
                Some(i) => {
                    self.highlight_selection(i);
                    self.mode = Mode::Normal;
                }
                None => self.fail(format!("no color '{c}'")),
            },
            (f @ ("f" | "F" | "t" | "T"), Key::Char(ch)) => {
                let (forward, till) = (f == "f" || f == "t", f.eq_ignore_ascii_case("t"));
                self.last_find = Some((ch, forward, till));
                self.find_char(ch, forward, till, false);
            }
            ("d", Key::Char('d')) => self.delete_at_cursor(),
            ("Z", Key::Char('Z')) => self.write_close(fx),
            ("Z", Key::Char('Q')) => self.quit(self.current, true, fx),
            _ => {}
        }
    }

    pub fn window_count(&self) -> usize {
        self.windows.len().max(1)
    }

    pub fn current_window(&self) -> usize {
        self.current
    }

    /// What tells window `i` apart from the others, however they are
    /// numbered as windows close.
    pub fn window_id(&self, i: usize) -> u64 {
        self.windows.get(i).map_or(0, |w| w.id)
    }

    /// Where window `i` looks on the pages.
    pub fn window_view(&self, i: usize) -> &View {
        if i == self.current { &self.view } else { &self.windows[i].view }
    }

    /// Whether window `i` shows the canvas rather than the pages.
    pub fn window_on_canvas(&self, i: usize) -> bool {
        if i == self.current { self.on_canvas } else { self.windows[i].on_canvas }
    }

    /// Where window `i` looks on the canvas.
    pub fn window_canvas_view(&self, i: usize) -> &View {
        if i == self.current { &self.canvas_view } else { &self.windows[i].canvas_view }
    }

    /// Where each window is in `area`, in order on screen, y down.
    pub fn window_rects(&self, area: Rect) -> Vec<(usize, Rect)> {
        self.split.rects(area)
    }

    /// Gives window `i` a viewport of `size`, keeping the view on the
    /// document, and the cursor on screen if it was, as Vim keeps it in
    /// a window made smaller, unless a search being typed has moved the
    /// view, as it does only in the current window. There, a note being
    /// placed or written is kept on screen instead.
    pub fn resize_window(&mut self, i: usize, size: Vec2) {
        let searching = i == self.current && matches!(self.mode, Mode::Search { .. });
        let jumping = i == self.current && self.mode == Mode::Jump;
        let writing = i == self.current && matches!(self.mode, Mode::Place | Mode::Insert | Mode::Clip);
        self.with_window(i, |e| {
            e.resize_canvas(size);
            if e.view.size == size {
                return;
            }
            let shown = e.cursor_world().is_some_and(|r| e.view.viewport().contains(r.center()));
            e.view.size = size;
            e.view.scroll(Vec2::ZERO);
            if writing {
                e.follow_placing();
                e.follow_insert();
            } else if shown && !searching {
                e.follow_cursor();
            }
            // Matches labelled may have gone off screen, or others come on,
            // in the current window, which alone labels them.
            if jumping {
                e.label_matches();
            }
        });
    }

    /// Runs `f` on window `i` as if it were current.
    fn with_window<T>(&mut self, i: usize, f: impl FnOnce(&mut Self) -> T) -> T {
        if i == self.current {
            return f(self);
        }
        let current = self.current;
        self.swap_window(current);
        self.swap_window(i);
        let out = f(self);
        self.swap_window(i);
        self.swap_window(current);
        out
    }

    /// Swaps what window `i` keeps for the editor's own fields.
    fn swap_window(&mut self, i: usize) {
        let w = &mut self.windows[i];
        std::mem::swap(&mut self.view, &mut w.view);
        std::mem::swap(&mut self.cursor, &mut w.cursor);
        std::mem::swap(&mut self.sticky_x, &mut w.sticky_x);
        std::mem::swap(&mut self.on_canvas, &mut w.on_canvas);
        std::mem::swap(&mut self.canvas_view, &mut w.canvas_view);
        std::mem::swap(&mut self.canvas_cursor, &mut w.canvas_cursor);
        // The text of pages left out of the view is not gone to.
        self.text.hidden = (0..self.view.pages.len()).map(|p| !self.view.laid_out(p)).collect();
    }

    /// Makes window `i` current, leaving a selection, which is of the
    /// window left, as Vim does.
    fn go_to_window(&mut self, i: usize) {
        if i == self.current {
            return;
        }
        self.previous = Some(self.window_id(self.current));
        let current = self.current;
        self.swap_window(current);
        self.swap_window(i);
        self.current = i;
        if self.selecting().is_some() {
            self.mode = Mode::Normal;
        }
        self.changed();
    }

    /// Splits the current window in two, as `:split` does, or `:vsplit`
    /// if `across`; the new one, above or left, is current.
    fn split_window(&mut self, across: bool) {
        let room = if across { self.view.size.x } else { self.view.size.y };
        if room / 2.0 < MIN_WINDOW {
            self.fail("not enough room");
            return;
        }
        if self.windows.is_empty() {
            self.windows.push(Window::default());
        }
        self.next_id += 1;
        let w = Window {
            id: self.next_id,
            view: self.view.clone(),
            cursor: self.cursor,
            sticky_x: self.sticky_x,
            on_canvas: self.on_canvas,
            canvas_view: self.canvas_view.clone(),
            canvas_cursor: self.canvas_cursor,
        };
        self.windows.push(w);
        let i = self.windows.len() - 1;
        self.split.insert(self.current, i, across);
        self.go_to_window(i);
    }

    /// Closes window `i`, as `:close` does, unless it is the last; if it
    /// is the current one, the window taking its room is current instead.
    fn close_window(&mut self, i: usize) {
        let Some(to) = self.split.close(i) else {
            self.fail("cannot close the last window");
            return;
        };
        let gone = self.window_id(i);
        if i == self.current {
            // What the editor's fields hold goes with the window, and those
            // of the window taking its room come in.
            self.swap_window(i);
            self.windows.remove(i);
            self.current = to;
            self.swap_window(to);
        } else {
            self.windows.remove(i);
            // Numbered as `split` now numbers it.
            self.current -= usize::from(self.current > i);
        }
        if self.previous == Some(gone) {
            self.previous = None;
        }
        self.mode = Mode::Normal;
        self.changed();
    }

    /// Closes every window but the current one, as `:only` does.
    fn only_window(&mut self) {
        if self.window_count() == 1 {
            self.message = "already only one window".into();
            return;
        }
        let id = self.window_id(self.current);
        self.windows.retain(|w| w.id == id);
        (self.split, self.current, self.previous) = (Split::default(), 0, None);
        self.changed();
    }

    /// Goes to the next window on screen, or the one before if `back`,
    /// around the ends; with a count, to the window counted, as ^W w does.
    fn next_window(&mut self, back: bool) {
        let order = self.split.order();
        // Refused with no other, as Vim rings the bell, unless counted 1.
        if order.len() == 1 && self.count != Some(1) {
            self.refused += 1;
            return;
        }
        let at = order.iter().position(|&w| w == self.current).unwrap_or(0);
        let to = match self.count {
            Some(_) => self.counted_window(),
            None if back => order[(at + order.len() - 1) % order.len()],
            None => order[(at + 1) % order.len()],
        };
        self.go_to_window(to);
    }

    /// The window counted, in order on screen as Vim numbers them, or the
    /// last with a count past it; with none, the current one.
    fn counted_window(&self) -> usize {
        let order = self.split.order();
        self.count.map_or(self.current, |n| order[n.clamp(1, order.len()) - 1])
    }

    /// Goes back to the window last current, as ^W p does.
    fn previous_window(&mut self) {
        match self.previous.and_then(|id| self.windows.iter().position(|w| w.id == id)) {
            Some(i) => self.go_to_window(i),
            None => self.refused += 1,
        }
    }

    /// Goes to the window `n` windows the way `dir` points on screen, y
    /// down, as far as there are, along the cursor's line or column, as
    /// ^W h, j, k and l do.
    fn window_beside(&mut self, dir: Vec2) {
        let (v, cursor) = match self.on_canvas {
            true => (self.canvas_view.viewport(), Some(self.canvas_cursor_world())),
            false => (self.view.viewport(), self.cursor_world()),
        };
        // From the top left, y down as on screen.
        let at = cursor.map_or(Vec2::splat(0.5), |r| Vec2::new(r.center().x - v.min.x, v.max.y - r.center().y) / v.size());
        match self.split.beside(self.current, at, dir, self.count.unwrap_or(1)) {
            Some(i) => self.go_to_window(i),
            None => self.refused += 1,
        }
    }

    /// Runs a window command, the key after ^W, and says whether it is one.
    fn window_key(&mut self, k: Key, fx: &mut Vec<Effect>) -> bool {
        match k {
            Key::Char('h') | Key::Ctrl('h') | Key::Left => self.window_beside(Vec2::NEG_X),
            Key::Char('j') | Key::Ctrl('j') | Key::Down => self.window_beside(Vec2::Y),
            Key::Char('k') | Key::Ctrl('k') | Key::Up => self.window_beside(Vec2::NEG_Y),
            Key::Char('l') | Key::Ctrl('l') | Key::Right => self.window_beside(Vec2::X),
            Key::Char('s' | 'S') | Key::Ctrl('s') => self.split_window(false),
            Key::Char('v') | Key::Ctrl('v') => self.split_window(true),
            Key::Char('w') | Key::Ctrl('w') => self.next_window(false),
            Key::Char('W') => self.next_window(true),
            Key::Char('p') | Key::Ctrl('p') => self.previous_window(),
            // With a count, of the window counted, as with `:close N` in Vim.
            Key::Char('c') => self.close_window(self.counted_window()),
            Key::Char('q') | Key::Ctrl('q') => self.quit(self.counted_window(), false, fx),
            Key::Char('o') | Key::Ctrl('o') => {
                self.go_to_window(self.counted_window());
                self.only_window();
            }
            _ => return false,
        }
        true
    }

    /// Closes window `i`, or with only one, quits, as `:q` does, unless
    /// annotations are unsaved and not to be discarded.
    fn quit(&mut self, i: usize, discard: bool, fx: &mut Vec<Effect>) {
        if self.window_count() > 1 {
            self.close_window(i);
        } else if self.dirty() && !discard {
            self.fail(format!("unsaved {} (add ! to discard, or :wq)", self.unwritten()));
        } else {
            fx.push(Effect::Quit);
        }
    }

    /// The page of the cursor, or with no text to put it on yet, the
    /// page on screen.
    fn page(&self) -> usize {
        self.page_in(&self.view, self.cursor)
    }

    /// The page of `cursor` in a window looking as `view` does, as `page`,
    /// whose text may be on pages that the current window leaves out.
    fn page_in(&self, view: &View, cursor: Pos) -> usize {
        let text = self.text.text_of(cursor.page).filter(|t| cursor.idx < t.glyphs.len());
        if view.laid_out(cursor.page) && text.is_some() { cursor.page } else { view.current_page() }
    }

    fn place_cursor(&mut self, f: f32) {
        if let Some(r) = self.cursor_world() {
            self.view.place(r.center().y, f);
        }
    }

    fn keep_cursor_on_screen(&mut self) {
        let Some(r) = self.cursor_world() else { return };
        let v = self.view.viewport();
        if r.max.y > v.max.y {
            self.cursor_to_screen(0.05);
        } else if r.min.y < v.min.y {
            self.cursor_to_screen(0.95);
        } else if r.max.x < v.min.x || r.min.x > v.max.x {
            self.cursor_to_screen((v.max.y - r.center().y) / v.height());
        }
    }

    /// Makes window `i` current and puts its cursor on the text nearest
    /// to world position `at` on the page there, as a click does in Vim,
    /// and says whether it does anything: a note being written or
    /// something moved by keys is left first and a selection ended, and
    /// it does nothing in other modes, as on the command line, nor in a
    /// window showing the canvas, where the pointer draws. The page is
    /// scrolled only as far as shows the text gone to, so that it stays
    /// under the pointer.
    pub fn click(&mut self, i: usize, at: Vec2) -> bool {
        if self.window_on_canvas(i) {
            return false;
        }
        match self.mode {
            Mode::Insert => self.finish_insert(),
            Mode::Move => self.finish_move(),
            Mode::Visual { .. } => self.mode = Mode::Normal,
            Mode::Normal => {}
            _ => return false,
        }
        // What is composed is for the mode it was composed in.
        self.preedit.clear();
        self.go_to_window(i);
        (self.pending, self.count) = (String::new(), None);
        self.message.clear();
        let found = self.view.from_world(at).and_then(|(page, p)| self.text.nearest(page, p));
        self.clicked_text = found.is_some();
        if let Some(p) = found {
            self.cursor = p;
            if let Some(r) = self.cursor_world() {
                self.view.ensure_visible(r, 0.0);
            }
        }
        self.changed();
        true
    }

    /// Selects from the cursor to the text nearest to world position `at`
    /// of the current window's pages, as the pointer is dragged from a
    /// click there, and says whether that moved the cursor. Text that
    /// does not read on, across a hidden page, is not reached. From a
    /// click that found no text, as on a page with none, nothing is
    /// selected: the cursor, left where it was, is not what was clicked.
    pub fn select_to(&mut self, at: Vec2) -> bool {
        let begins = self.mode == Mode::Normal && self.clicked_text;
        if self.on_canvas || !(begins || matches!(self.mode, Mode::Visual { .. })) {
            return false;
        }
        let found = self.view.from_world(at).and_then(|(page, p)| self.text.nearest(page, p));
        let Some(p) = found.filter(|&p| p != self.cursor && self.text.is_valid(self.cursor)) else { return false };
        let anchor = if self.mode == Mode::Normal { self.cursor } else { self.anchor };
        if self.text.hidden_between(anchor.min(p), anchor.max(p)) {
            return false;
        }
        (self.anchor, self.cursor) = (anchor, p);
        if self.mode == Mode::Normal {
            self.mode = Mode::Visual { line: false };
        }
        if let Some(r) = self.cursor_world() {
            self.view.ensure_visible(r, 0.0);
        }
        self.changed();
        true
    }

    /// Scrolls window `i`'s pages by `by` logical pixels, as the content
    /// is dragged, as the wheel does, without going to the window, as in
    /// Vim. The cursor is kept on screen, as ^E and ^Y keep it.
    pub fn pan_pages(&mut self, i: usize, by: Vec2) {
        self.move_pages(i, |view| view.scroll(Vec2::new(-by.x, by.y)));
    }

    /// Zooms window `i`'s pages by `factor`, keeping what is at world
    /// position `at` where it is on screen, as a pinch does, the cursor
    /// kept on screen as `pan_pages` keeps it.
    pub fn zoom_pages_at(&mut self, i: usize, factor: f32, at: Vec2) {
        self.move_pages(i, |view| view.zoom_about(factor, at));
    }

    /// Moves where window `i` looks on the pages as `to` does, for the
    /// pointer, and keeps the cursor on screen.
    fn move_pages(&mut self, i: usize, to: impl FnOnce(&mut View)) {
        let (cursor, center, zoom) = (self.cursor, self.view.center, self.view.zoom);
        let keep = self.keeps_text_cursor_on_screen(i);
        let jumping = i == self.current && self.mode == Mode::Jump;
        self.with_window(i, |e| {
            to(&mut e.view);
            if keep {
                e.keep_cursor_on_screen();
            }
            // Matches labelled may have gone off screen, or others come on.
            if jumping {
                e.label_matches();
            }
            e.changed();
        });
        if i == self.current {
            self.keep_selection_reading_on(cursor, center, zoom);
        }
    }

    /// Whether window `i`'s cursor is kept on screen as the pointer moves
    /// its pages: not while a note or an area to clip is placed or a note
    /// written, by where the cursor was, nor while a search is typed,
    /// which left shows the view as it was.
    fn keeps_text_cursor_on_screen(&self, i: usize) -> bool {
        i != self.current || !matches!(self.mode, Mode::Place | Mode::Insert | Mode::Clip | Mode::Search { .. })
    }

    fn zoom(&mut self, factor: f32) {
        if self.on_canvas {
            return self.zoom_canvas(factor);
        }
        self.view.set_zoom(self.view.zoom * factor);
        self.follow_cursor();
    }

    /// The zoom of what the window shows.
    fn shown_zoom(&self) -> f32 {
        if self.on_canvas { self.canvas_view.zoom } else { self.view.zoom }
    }

    fn info(&self) -> String {
        let n = self.annots.len();
        format!("{} pages, {n} annotation{}", self.view.pages.len(), if n == 1 { "" } else { "s" })
    }

    fn enter_visual(&mut self, line: bool) {
        if self.text.is_valid(self.cursor) {
            self.anchor = self.cursor;
            self.mode = Mode::Visual { line };
        }
    }

    /// Whether there is a selection, and of lines; also while searching
    /// from one.
    fn selecting(&self) -> Option<bool> {
        match (self.mode, self.line_back) {
            (Mode::Visual { line }, _) | (Mode::Search { .. }, Mode::Visual { line }) => Some(line),
            _ => None,
        }
    }

    /// Selected glyph range in document order.
    fn selection(&self) -> (Pos, Pos) {
        let (a, b) = if self.anchor <= self.cursor { (self.anchor, self.cursor) } else { (self.cursor, self.anchor) };
        match self.selecting() {
            Some(true) => (self.text.line_start(a), self.text.line_end(b)),
            _ => (a, b),
        }
    }

    fn visual(&mut self, k: Key, fx: &mut Vec<Effect>) {
        if !self.pending.is_empty() {
            let p = std::mem::take(&mut self.pending);
            self.prefixed(&p, k, fx);
            self.count = None;
            return;
        }
        if self.count_digit(k) {
            return;
        }
        if self.motion(k) || self.view_key(k) {
            return;
        }
        match k {
            Key::Esc | Key::Ctrl('c') => self.mode = Mode::Normal,
            Key::Char('v') | Key::Char('V') => {
                let line = k == Key::Char('V');
                self.mode = if self.mode == (Mode::Visual { line }) { Mode::Normal } else { Mode::Visual { line } };
            }
            Key::Char('o') => std::mem::swap(&mut self.anchor, &mut self.cursor),
            Key::Ctrl('v') => self.fail(PASTE_HINT),
            Key::Ctrl('q') => {
                let (a, b) = self.selection();
                let page = self.cursor.page;
                let quads: Vec<Quad> = self.text.line_quads(a, b).into_iter().filter(|q| q.0 == page).map(|q| q.1).collect();
                match Quad::enclosing(&quads) {
                    Some(q) => self.clip_area(page, q.bbox()),
                    None => self.start_clip(),
                }
            }
            Key::Char('/') => self.start_line(Mode::Search { forward: true }),
            Key::Char('?') => self.start_line(Mode::Search { forward: false }),
            Key::Char(c @ ('g' | 'z' | ']' | '[' | '"' | 'c' | 'a' | 'f' | 'F' | 't' | 'T')) => {
                // The count is for the key that completes it, as in `3gg`.
                self.pending.push(c);
                return;
            }
            Key::Ctrl('w') => {
                self.pending.push_str("^W");
                return;
            }
            Key::Char('s') | Key::Enter => {
                self.highlight_selection(self.color);
                self.mode = Mode::Normal;
            }
            Key::Char('y') => {
                let (a, b) = self.selection();
                let text = self.text.text_between(a, b);
                self.message = format!("yanked {} characters", text.chars().count());
                fx.push(Effect::Yank(text));
                self.mode = Mode::Normal;
            }
            Key::Char('x') | Key::Char('d') => {
                let (a, b) = self.selection();
                let hit: Vec<usize> = self.annots_touching(a, b);
                self.delete_annots(hit);
                self.mode = Mode::Normal;
            }
            _ => {}
        }
        self.count = None;
    }

    /// Highlights the selection in the color at `swatch` in the palette.
    fn highlight_selection(&mut self, swatch: usize) {
        let (a, b) = self.selection();
        let quads = self.text.line_quads(a, b);
        if quads.is_empty() {
            return;
        }
        self.snapshot();
        let color = PALETTE[swatch].highlight;
        let mut page_annot: Option<Annot> = None;
        for (page, quad) in quads {
            match &mut page_annot {
                Some(Annot { page: p, kind: AnnotKind::Highlight { quads }, .. }) if *p == page => quads.push(quad),
                _ => {
                    self.annots.extend(page_annot.take());
                    page_annot = Some(Annot { page, color, kind: AnnotKind::Highlight { quads: vec![quad] } });
                }
            }
        }
        self.annots.extend(page_annot);
        self.cursor = a;
        self.changed();
    }

    /// Annotations under the cursor glyph, topmost first.
    fn annots_at(&self, p: Pos) -> Vec<usize> {
        self.annots_in(&self.hits_on(p.page), p)
    }

    /// What puts each annotation on `page` under a glyph, worked out once
    /// for all the glyphs looked at: finding the glyph a note is about
    /// goes through the page, and its box wraps its text.
    fn hits_on(&self, page: usize) -> Vec<Hit> {
        let on_page = self.annots.iter().enumerate().filter(|(_, a)| a.page == page);
        let hit = |(index, a): (usize, &Annot)| {
            let (about, areas) = match &a.kind {
                AnnotKind::Highlight { quads } => (None, quads.iter().map(Quad::bbox).collect()),
                AnnotKind::Note { anchor: Some(_), at, width, text, size } => {
                    (self.annot_target(a), vec![note_rect(*at, *width, text, *size)])
                }
                AnnotKind::Note { anchor: None, at, width, text, size } => {
                    // A note sits below the glyph it was attached to.
                    let mut r = note_rect(*at, *width, text, *size);
                    r.min.y -= size * 1.5;
                    (None, vec![r])
                }
            };
            Hit { index, about, areas }
        };
        on_page.map(hit).collect()
    }

    /// As `annots_at`, with `hits` those `hits_on` the page of `p`.
    fn annots_in(&self, hits: &[Hit], p: Pos) -> Vec<usize> {
        let Some(g) = self.text.glyph(p) else { return vec![] };
        let c = g.quad.center();
        let under = |h: &&Hit| h.about == Some(p) || h.areas.iter().any(|r| r.contains(c));
        let mut found: Vec<usize> = hits.iter().filter(under).map(|h| h.index).collect();
        found.sort_by_key(|&i| (!matches!(self.annots[i].kind, AnnotKind::Note { .. }), std::cmp::Reverse(i)));
        found
    }

    fn annots_touching(&self, a: Pos, b: Pos) -> Vec<usize> {
        let mut hits = Vec::new();
        let mut on = (a.page, self.hits_on(a.page));
        let mut p = a;
        loop {
            if on.0 != p.page {
                on = (p.page, self.hits_on(p.page));
            }
            for i in self.annots_in(&on.1, p) {
                if !hits.contains(&i) {
                    hits.push(i);
                }
            }
            match self.text.next(p) {
                Some((n, _)) if n <= b => p = n,
                _ => break,
            }
        }
        hits
    }

    fn delete_annots(&mut self, mut idx: Vec<usize>) {
        if idx.is_empty() {
            self.fail("no annotation here");
            return;
        }
        self.snapshot();
        idx.sort_unstable_by(|a, b| b.cmp(a));
        let n = idx.len();
        for i in idx {
            self.annots.remove(i);
        }
        self.message = format!("deleted {n} annotation{}", if n == 1 { "" } else { "s" });
        self.changed();
    }

    /// Gives annotations the swatch `i`: highlights its highlight, notes
    /// its ink.
    fn recolor(&mut self, idx: Vec<usize>, i: usize) {
        if idx.is_empty() {
            self.fail("no annotation here");
            return;
        }
        let color = |a: &Annot| match a.kind {
            AnnotKind::Highlight { .. } => PALETTE[i].highlight,
            AnnotKind::Note { .. } => PALETTE[i].ink,
        };
        let n = idx.len();
        // No step to undo when nothing changes.
        if idx.iter().any(|&j| self.annots[j].color != color(&self.annots[j])) {
            self.snapshot();
            for j in idx {
                self.annots[j].color = color(&self.annots[j]);
            }
            self.changed();
        }
        self.message = format!("{n} annotation{} {}", if n == 1 { "" } else { "s" }, PALETTE[i].name);
    }

    fn delete_at_cursor(&mut self) {
        let hit = self.annots_at(self.cursor).into_iter().take(1).collect();
        self.delete_annots(hit);
    }

    fn undo(&mut self) {
        match self.undo.pop() {
            Some((annots, canvas)) => {
                let now = (std::mem::replace(&mut self.annots, annots), std::mem::replace(&mut self.canvas, canvas));
                self.redo.push(now.0, now.1);
                self.changed();
            }
            None => self.fail("already at oldest change"),
        }
    }

    fn redo(&mut self) {
        match self.redo.pop() {
            Some((annots, canvas)) => {
                let now = (std::mem::replace(&mut self.annots, annots), std::mem::replace(&mut self.canvas, canvas));
                self.undo.push(now.0, now.1);
                self.changed();
            }
            None => self.fail("already at newest change"),
        }
    }

    /// The glyph an annotation starts at: the first glyph of a highlight,
    /// or the one a note is about, or else hangs below.
    fn annot_target(&self, a: &Annot) -> Option<Pos> {
        let at = match &a.kind {
            AnnotKind::Highlight { quads } => {
                // Just inside the left edge, so not on the space before it.
                let q = quads.first()?;
                let along = q.ur - q.ul;
                let inset = along.normalize_or_zero() * (along.length() / 2.0).min(0.5);
                (q.ul + q.ll) / 2.0 + inset
            }
            AnnotKind::Note { at, anchor, .. } => anchor.unwrap_or(*at) + Vec2::new(0.5, -1.5),
        };
        self.text.glyph_at(a.page, at).or_else(|| self.text.nearest(a.page, at))
    }

    /// Moves to the next or previous annotation in reading order.
    fn jump_annot(&mut self, forward: bool) {
        let mut targets: Vec<Pos> = self.annots.iter().filter_map(|a| self.annot_target(a)).collect();
        targets.sort_unstable();
        let c = self.cursor;
        let target = if forward {
            targets.iter().find(|&&p| p > c).or(targets.first())
        } else {
            targets.iter().rev().find(|&&p| p < c).or(targets.last())
        };
        match target {
            Some(&p) => {
                self.cursor = p;
                self.follow_cursor();
            }
            None => {
                self.message = "no annotations".into();
                self.refused += 1;
            }
        }
    }

    /// Edits the note at the cursor, or starts placing a new one.
    fn start_insert(&mut self) {
        let Some(g) = self.text.glyph(self.cursor) else { return };
        let existing = self.annots_at(self.cursor).into_iter().find(|&i| matches!(self.annots[i].kind, AnnotKind::Note { .. }));
        if let Some(i) = existing {
            let AnnotKind::Note { at, width, text, anchor, .. } = &self.annots[i].kind else { unreachable!() };
            self.line = text.clone();
            self.insert = Some((self.annots[i].page, *at, *width, *anchor));
            self.editing = Some(i);
            self.mode = Mode::Insert;
            // Which may be far from its glyph.
            self.follow_insert();
            return;
        }
        let b = g.quad.bbox();
        let rect = self.suggest_box(self.cursor).unwrap_or(Rect { min: b.min, max: b.min + CELL });
        let anchor = Some(Vec2::new(b.min.x, b.max.y));
        self.placing = Some(Placing { page: self.cursor.page, anchor, at: rect.min, size: rect.size(), mark: None });
        self.mode = Mode::Place;
        self.follow_placing();
    }

    /// A box for a note about the glyph at `about` to start from, a line
    /// high, below the glyph: the margin nearer to the glyph, level with
    /// it, below the notes already there; or below the glyph, when neither
    /// margin is wide enough. Always on the page, over a note if need be.
    fn suggest_box(&self, about: Pos) -> Option<Rect> {
        let b = self.text.glyph(about)?.quad.bbox();
        let bounds = self.note_area(about.page);
        let (edge_l, edge_r) = (bounds.min.x, bounds.max.x);
        let height = note_rect(Vec2::ZERO, 0.0, "", NOTE_SIZE).height();
        // Text set sideways, such as the identifier arXiv prints down the
        // margin, is not where the margin ends, unless all of it is, as on
        // a table turned to fit its page.
        let level = |g: &&crate::text::Glyph| {
            let along = g.quad.ur - g.quad.ul;
            along.x.abs() > along.y.abs()
        };
        let glyphs = &self.text.page(about.page)?.glyphs;
        let any_level = glyphs.iter().any(|g| level(&g));
        let glyphs = glyphs.iter().filter(|g| !any_level || level(g)).map(|g| g.quad.bbox());
        let (left, right) = glyphs.fold((f32::MAX, f32::MIN), |(l, r), g| (l.min(g.min.x), r.max(g.max.x)));
        let wide = |a: f32, b: f32| (b - a >= MARGIN_CELLS * CELL.x).then_some((a, b));
        let margin_l = wide(edge_l, left - NOTE_GAP);
        let margin_r = wide(right + NOTE_GAP, edge_r);
        let (x0, x1) = match (margin_l, margin_r) {
            (Some(l), Some(_)) if b.min.x - left < right - b.max.x => l,
            (_, Some(r)) => r,
            (Some(l), None) => l,
            (None, None) => {
                let x0 = b.min.x.min(edge_r - BELOW_CELLS * CELL.x).max(edge_l);
                let x1 = (x0 + BELOW_CELLS * CELL.x).min(edge_r);
                let rect = Rect { min: Vec2::new(x0, b.max.y + 1.0), max: Vec2::new(x1, b.max.y + 1.0 + height) };
                return Some(moved_into(rect, bounds));
            }
        };
        // The first line of the note level with the glyph.
        let mut rect = Rect { min: Vec2::new(x0, b.min.y - NOTE_PADDING), max: Vec2::new(x1, b.min.y - NOTE_PADDING + height) };
        let others: Vec<Rect> = (self.annots.iter())
            .filter(|a| a.page == about.page)
            .filter_map(|a| match &a.kind {
                AnnotKind::Note { at, width, text, size, .. } => Some(note_rect(*at, *width, text, *size)),
                AnnotKind::Highlight { .. } => None,
            })
            .collect();
        // Each note in the way moves it further down, past that note.
        let apart = |n: Rect, r: &Rect| {
            n.max.x + NOTE_GAP <= r.min.x || r.max.x + NOTE_GAP <= n.min.x || n.max.y + NOTE_GAP <= r.min.y || r.max.y + NOTE_GAP <= n.min.y
        };
        while let Some(r) = others.iter().find(|r| !apart(rect, r)) {
            let down = r.max.y + NOTE_GAP - rect.min.y;
            rect.min.y += down;
            rect.max.y += down;
        }
        Some(moved_into(rect, bounds))
    }

    /// Where notes go on `page`: inside its edges by `NOTE_EDGE`.
    fn note_area(&self, page: usize) -> Rect {
        let page = &self.view.pages[page];
        Rect { min: page.origin + NOTE_EDGE, max: page.origin + page.size - NOTE_EDGE }
    }

    /// Shows the box of the note being placed, and while an area is
    /// marked, the cell the cursor is on, if not all of the area fits.
    fn follow_placing(&mut self) {
        if let Some(p) = self.placing {
            let margin = SCROLL_OFF * self.view.zoom;
            self.view.ensure_visible(self.view.rect_to_world(p.page, p.rect()), margin);
            if p.mark.is_some() {
                self.view.ensure_visible(self.view.rect_to_world(p.page, Rect { min: p.at, max: p.at + CELL }), margin);
            }
        }
    }

    /// Shows the note being written, and if not all of it fits, its last
    /// line, which is typed on.
    fn follow_insert(&mut self) {
        self.follow_canvas_insert();
        if let Some((page, at, width, _)) = self.insert {
            let margin = SCROLL_OFF * self.view.zoom;
            let r = note_rect(at, width, &self.written(), NOTE_SIZE);
            self.view.ensure_visible(self.view.rect_to_world(page, r), margin);
            let last = Rect { min: Vec2::new(r.min.x, r.max.y - CELL.y - 2.0 * NOTE_PADDING), max: r.max };
            self.view.ensure_visible(self.view.rect_to_world(page, last), margin);
        }
    }

    fn place_key(&mut self, k: Key) {
        let Some(mut p) = self.placing else { return };
        let gg = !self.pending.is_empty();
        if gg {
            self.pending.clear();
            if k != Key::Char('g') {
                self.count = None;
                // Esc drops the command begun, as in normal mode, and
                // leaves the note to place.
                if matches!(k, Key::Esc | Key::Ctrl('c')) {
                    return;
                }
                return self.fail("place the note (h j k l), or write it here (Enter)");
            }
        } else if self.count_digit(k) {
            return;
        }
        let n = self.count.take().unwrap_or(1) as f32;
        let bounds = self.note_area(p.page);
        // What moves: the box, or while an area is marked, the cell.
        let size = if p.mark.is_some() { CELL } else { p.size };
        let to = match k {
            _ if let Some(to) = grid_motion(k, p.at, size, bounds, n, gg) => to,
            Key::Char('g') => {
                self.pending.push('g');
                return;
            }
            Key::Char('v') => {
                match p.mark {
                    None => p.mark = Some(p.at),
                    // The area marked is the box from now on.
                    Some(_) => {
                        let r = p.rect();
                        (p.at, p.size, p.mark) = (r.min, r.size(), None);
                    }
                }
                p.at
            }
            Key::Char('o') => match p.mark {
                Some(m) => {
                    p.mark = Some(p.at);
                    m
                }
                None => return self.fail("mark an area (v) to go to its other corner"),
            },
            Key::Enter => {
                let r = p.rect();
                self.placing = None;
                self.line.clear();
                self.insert = Some((p.page, r.min, r.width(), p.anchor));
                self.editing = None;
                self.mode = Mode::Insert;
                return;
            }
            Key::Esc | Key::Ctrl('c') => {
                self.placing = None;
                self.mode = Mode::Normal;
                return;
            }
            Key::Ctrl('v') => return self.fail(PLACE_PASTE_HINT),
            _ => return self.fail("place the note (h j k l), or write it here (Enter)"),
        };
        // Inside the page, unless the box is larger.
        let size = if p.mark.is_some() { CELL } else { p.size };
        p.at = to.min(bounds.max - size).max(bounds.min);
        self.placing = Some(p);
        self.follow_placing();
        self.changed();
    }

    fn insert_key(&mut self, k: Key, fx: &mut Vec<Effect>) {
        match k {
            Key::Ctrl('v') => fx.push(Effect::Paste),
            Key::Esc | Key::Ctrl('c') => self.finish_insert(),
            Key::Enter => self.line.push('\n'),
            Key::Backspace => {
                self.line.pop();
            }
            // As in Vim: the spaces before the cursor and the word before
            // them, or a line break alone.
            Key::Ctrl('w') if self.line.ends_with('\n') => {
                self.line.pop();
            }
            Key::Ctrl('w') => {
                let t = self.line.trim_end_matches(|c: char| c.is_whitespace() && c != '\n');
                let t = t.trim_end_matches(|c: char| !c.is_whitespace()).len();
                self.line.truncate(t);
            }
            Key::Char(c) => self.line.push(c),
            _ => return,
        }
        // As it grows down.
        self.follow_insert();
        self.changed();
    }

    /// Text from the clipboard, as ^V asks for it, for a note being
    /// written, the command line or a jump. Elsewhere it would run as
    /// keys, so it is refused.
    pub fn paste(&mut self, text: &str) {
        let blank = |c: char| if c == '\t' { Some(' ') } else { (!c.is_control()).then_some(c) };
        // Its line breaks as spaces, as the text searched reads them.
        let one_line = || -> String {
            let text = text.trim_end_matches('\n');
            text.chars().filter_map(|c| if c == '\n' { Some(' ') } else { blank(c) }).collect()
        };
        match self.mode {
            Mode::Insert => {
                self.line.extend(text.chars().filter_map(|c| if c == '\n' { Some(c) } else { blank(c) }));
                self.follow_insert();
            }
            Mode::Command | Mode::Search { .. } => {
                self.line.push_str(&one_line());
                self.preview_search();
            }
            Mode::Normal | Mode::Visual { .. } | Mode::Place => {
                // Like a key that no command takes, it ends one begun.
                self.pending.clear();
                self.count = None;
                self.fail(if self.mode == Mode::Place { PLACE_PASTE_HINT } else { PASTE_HINT });
            }
            Mode::Help => {}
            Mode::Move | Mode::Clip => self.fail(PASTE_HINT),
            Mode::Jump => self.type_jump(&one_line()),
        }
        self.changed();
    }

    /// The note being written as shown, with the text composed for it.
    fn written(&self) -> String {
        format!("{}{}", self.line, self.preedit)
    }

    /// The note being written, beside which the input method offers what
    /// it may compose: its page, its rect, and where across it the text
    /// composed starts, on the row it starts on.
    pub fn composing(&self) -> Option<(usize, Rect, f32)> {
        let (page, at, width, _) = self.insert?;
        let written = self.written();
        let wrapped = wrap(&written, width, NOTE_SIZE).join("\n");
        let start = wrapped_at(&written, &wrapped, self.line.len());
        let row = wrapped[..start].rsplit('\n').next().unwrap_or_default();
        let x = at.x + NOTE_PADDING + ui_width(row) * NOTE_SIZE;
        Some((page, note_rect(at, width, &written, NOTE_SIZE), x))
    }

    fn finish_insert(&mut self) {
        if self.canvas_insert.is_some() {
            return self.finish_canvas_insert();
        }
        self.mode = Mode::Normal;
        let text = std::mem::take(&mut self.line).trim_end().to_owned();
        let (Some((page, at, width, anchor)), editing) = (self.insert.take(), self.editing.take()) else { return };
        let color = PALETTE[self.color].ink;
        match editing {
            Some(i) if text.is_empty() => self.delete_annots(vec![i]),
            // No step to undo when nothing changes.
            Some(i) if matches!(&self.annots[i].kind, AnnotKind::Note { text: t, .. } if *t == text) => {}
            Some(i) => {
                self.snapshot();
                if let AnnotKind::Note { text: t, .. } = &mut self.annots[i].kind {
                    *t = text;
                }
            }
            None if text.is_empty() => {}
            None => {
                self.snapshot();
                self.annots.push(Annot { page, color, kind: AnnotKind::Note { at, width, text, size: NOTE_SIZE, anchor } });
            }
        }
        self.changed();
    }

    /// What the input method composes, for the command line or a note
    /// being written. It comes as keys once composed.
    pub fn compose(&mut self, text: &str) {
        if (self.line_preedit().is_some() || self.mode == Mode::Insert) && self.preedit != text {
            self.preedit = text.to_owned();
            // As a note grows down with it.
            self.follow_insert();
            self.changed();
        }
    }

    /// On the command line, what the input method composes for it, at
    /// the end of the left of the status.
    pub fn line_preedit(&self) -> Option<&str> {
        matches!(self.mode, Mode::Command | Mode::Search { .. }).then_some(self.preedit.as_str())
    }

    fn start_line(&mut self, mode: Mode) {
        self.line.clear();
        self.line_back = std::mem::replace(&mut self.mode, mode);
        self.line_view = (self.view.center, self.view.zoom);
        self.line_from = self.cursor;
    }

    fn line_key(&mut self, k: Key, fx: &mut Vec<Effect>) {
        match k {
            Key::Ctrl('v') => fx.push(Effect::Paste),
            Key::Esc | Key::Ctrl('c') => self.leave_line(),
            Key::Backspace if self.line.is_empty() => self.leave_line(),
            Key::Backspace => {
                self.line.pop();
                // As in Vim, a search erased starts again from the cursor.
                if self.line.is_empty() {
                    self.line_from = self.cursor;
                }
                self.preview_search();
            }
            Key::Enter => {
                let preview = self.preview.take();
                let line = std::mem::take(&mut self.line);
                let back = std::mem::take(&mut self.line_back);
                let mode = std::mem::replace(&mut self.mode, Mode::Normal);
                match mode {
                    Mode::Command if back == Mode::Help => self.help_command(line.trim(), fx),
                    Mode::Command => self.command(line.trim(), fx),
                    Mode::Search { forward } => {
                        // As in Vim, a search from a selection extends it.
                        self.mode = back;
                        let needle = if line.is_empty() {
                            match &self.last_search {
                                Some((s, _)) => s.clone(),
                                // As with n.
                                None => {
                                    self.message = "no previous search".into();
                                    self.refused += 1;
                                    return;
                                }
                            }
                        } else {
                            line
                        };
                        self.last_search = Some((needle.clone(), forward));
                        // To the match shown as it was typed, wherever ^G
                        // or ^T moved it; with nothing typed, none is
                        // shown, and the last search runs from the cursor.
                        let found = preview.or_else(|| self.text.search(self.cursor, &needle, forward));
                        self.go_to_match(&needle, found);
                        self.follow_cursor();
                    }
                    _ => {}
                }
            }
            Key::Char(c) => {
                self.line.push(c);
                self.preview_search();
            }
            Key::Ctrl(c @ ('g' | 't')) => self.step_preview(c == 'g'),
            _ => {}
        }
        self.changed();
    }

    /// Leaves the command line for where it was opened.
    fn leave_line(&mut self) {
        if let Mode::Search { .. } = self.mode {
            self.restore_view();
            self.preview = None;
        }
        self.mode = std::mem::take(&mut self.line_back);
    }

    fn jump_key(&mut self, k: Key, fx: &mut Vec<Effect>) {
        let jump = &mut self.jump;
        match k {
            Key::Ctrl('v') => fx.push(Effect::Paste),
            Key::Esc | Key::Ctrl('c') => self.mode = Mode::Normal,
            // To the nearest, as the match a search typed goes to.
            Key::Enter => match jump.targets.first() {
                Some(&(_, p, _)) => self.jump_to(p),
                None => self.mode = Mode::Normal,
            },
            Key::Backspace if jump.prefix.take().is_some() => self.changed(),
            Key::Backspace if jump.needle.is_empty() => self.mode = Mode::Normal,
            Key::Backspace => {
                jump.needle.pop();
                self.label_matches();
            }
            Key::Char(c) => {
                let label = |l: &str| jump.targets.iter().find(|t| t.0 == l).map(|t| t.1);
                if let Some(first) = jump.prefix {
                    match label(&format!("{first}{c}")) {
                        Some(p) => self.jump_to(p),
                        None => self.refused += 1,
                    }
                } else if let Some(p) = label(&c.to_string()) {
                    self.jump_to(p);
                } else if jump.targets.iter().any(|t| t.0.starts_with(c)) {
                    jump.prefix = Some(c);
                    self.changed();
                } else {
                    self.type_jump(&c.to_string());
                }
            }
            _ => {}
        }
    }

    /// Types `text` on after the letters typed for `s`, refused if none
    /// of the matches on screen would be left.
    fn type_jump(&mut self, text: &str) {
        let needle = format!("{}{text}", self.jump.needle);
        if text.is_empty() || self.matches_on_screen(&needle).is_empty() {
            self.refused += 1;
            return;
        }
        self.jump.needle = needle;
        self.label_matches();
    }

    fn jump_to(&mut self, p: Pos) {
        self.cursor = p;
        self.follow_cursor();
        self.mode = Mode::Normal;
    }

    /// The matches of `needle` that start on screen.
    fn matches_on_screen(&self, needle: &str) -> Vec<(Pos, Pos)> {
        let v = self.view.viewport();
        let pages = (0..self.view.pages.len()).filter(|&page| self.view.shows(page));
        let on_screen = |&(a, _): &(Pos, Pos)| self.glyph_world(a).is_some_and(|r| v.contains(r.center()));
        pages.flat_map(|page| self.text.matches(page, needle)).filter(on_screen).collect()
    }

    /// Labels the matches on screen of the letters typed for `s`, the
    /// nearest to the cursor with a letter alone, but not one at the
    /// cursor, already there. No label is a letter that could be typed on
    /// to match, so that typing on is never taken for a label; past as
    /// many as those make, matches have none.
    fn label_matches(&mut self) {
        let needle = &self.jump.needle;
        let mut found = self.matches_on_screen(needle);
        found.retain(|&(a, _)| a != self.cursor);
        let from = self.cursor_world().map_or(self.view.center, |r| r.center());
        let away = |p: Pos| self.glyph_world(p).map_or(f32::MAX, |r| (r.center() - from).length());
        found.sort_by(|a, b| away(a.0).total_cmp(&away(b.0)));
        let keys: Vec<char> = if found.is_empty() {
            Vec::new()
        } else {
            LABEL_KEYS.chars().filter(|&c| self.matches_on_screen(&format!("{needle}{c}")).is_empty()).collect()
        };
        // Those past the labels are still shown, and the nearest gone to
        // with Enter, as when every letter could be typed on.
        let labels = labels(&keys, found.len()).into_iter().chain(std::iter::repeat(String::new()));
        let targets: Vec<_> = labels.zip(found).map(|(l, (a, b))| (l, a, b)).collect();
        // The first letter of a label of two typed stands while the labels
        // do, as when the text read since adds no match on screen.
        if targets != self.jump.targets {
            self.jump.targets = targets;
            self.jump.prefix = None;
            self.changed();
        }
    }

    /// Whether the overview of keys is on screen.
    pub fn help_shown(&self) -> bool {
        self.mode == Mode::Help || self.line_back == Mode::Help
    }

    fn help_key(&mut self, k: Key) {
        let s = self.help_scroll;
        let scroll = match k {
            Key::Char('j') | Key::Down | Key::Enter | Key::Ctrl('e') => s.saturating_add(1),
            Key::Char('k') | Key::Up | Key::Ctrl('y') => s.saturating_sub(1),
            Key::Ctrl('d' | 'f') | Key::PageDown | Key::Char(' ') => s.saturating_add(10),
            Key::Ctrl('u' | 'b') | Key::PageUp => s.saturating_sub(10),
            Key::Char('g') => 0,
            Key::Char('G') => usize::MAX,
            Key::Char('q') | Key::Esc | Key::Ctrl('c') => {
                self.mode = Mode::Normal;
                s
            }
            Key::Char(':') => {
                self.start_line(Mode::Command);
                s
            }
            _ => s,
        };
        // Clamp here too, as several keys may come before the next frame.
        self.help_scroll = scroll.min(self.help_end.unwrap_or(usize::MAX));
    }

    /// Runs a command typed over the overview of keys. As in Vim's help
    /// window, `:q` and `:close` close it rather than ViDF or the window
    /// under it; other commands close it and run.
    fn help_command(&mut self, cmd: &str, fx: &mut Vec<Effect>) {
        match cmd {
            "" => self.mode = Mode::Help,
            "q" | "q!" => {}
            n if n.len() >= 3 && "close".starts_with(n) => {}
            _ => self.command(cmd, fx),
        }
    }

    /// Writes if needed, then closes the window, as `:x` does.
    fn write_close(&mut self, fx: &mut Vec<Effect>) {
        if self.window_count() == 1 {
            return self.write_quit(fx);
        }
        if self.dirty() {
            fx.push(Effect::Save);
        }
        self.close_window(self.current);
    }

    /// Writes, then quits; quits right away if there is nothing to write.
    fn write_quit(&mut self, fx: &mut Vec<Effect>) {
        if self.dirty() {
            self.quit_after_save = true;
            fx.push(Effect::Save);
        } else {
            fx.push(Effect::Quit);
        }
    }

    fn command(&mut self, cmd: &str, fx: &mut Vec<Effect>) {
        let (name, arg) = cmd.split_once(' ').map_or((cmd, ""), |(a, b)| (a, b.trim()));
        match name {
            "" => {}
            "w" => fx.push(Effect::Save),
            "q" | "q!" => self.quit(self.current, name == "q!", fx),
            "qa" if self.dirty() => self.fail(format!("unsaved {} (add ! to discard, or :wq)", self.unwritten())),
            "qa" | "qa!" => fx.push(Effect::Quit),
            "wq" | "x" => self.write_close(fx),
            "wqa" | "xa" => self.write_quit(fx),
            // Any abbreviation down to Vim's.
            n if n.len() >= 2 && "split".starts_with(n) => self.split_window(false),
            n if n.len() >= 2 && "vsplit".starts_with(n) => self.split_window(true),
            n if n.len() >= 3 && "close".starts_with(n) => self.close_window(self.current),
            n if n.len() >= 2 && "only".starts_with(n) => self.only_window(),
            n if n.len() >= 3 && "canvas".starts_with(n) => self.toggle_canvas(),
            "clear" => {
                let what = match (self.annots.is_empty(), self.canvas.is_empty()) {
                    (true, true) => return self.fail("nothing to clear"),
                    (false, true) => "all annotations",
                    (true, false) => "the canvas",
                    (false, false) => "all annotations and the canvas",
                };
                self.snapshot();
                self.annots.clear();
                self.canvas.clear();
                self.changed();
                let then = if self.older_canvas { ":w writes the canvas empty" } else { ":w restores the original PDF" };
                self.message = format!("cleared {what}; {then}");
            }
            "color" | "colour" => match swatch_by_name(arg) {
                Some(i) => {
                    self.color = i;
                    self.message = format!("color: {}", PALETTE[i].name);
                }
                None => {
                    let names: Vec<_> = PALETTE.iter().map(|s| format!("{} (\"{})", s.name, s.key)).collect();
                    self.message = names.join(", ");
                    // Asked for one there is not, rather than for them all.
                    if !arg.is_empty() {
                        self.refused += 1;
                    }
                }
            },
            "layout" => self.set_layout(arg),
            "zoom" => match arg.trim_end_matches('%').parse::<f32>() {
                // NaN parses too, but would panic laying the view out.
                Ok(z) if !z.is_nan() => self.zoom(z / 100.0 / self.shown_zoom()),
                _ => {
                    self.message = format!("zoom: {:.0}%", self.shown_zoom() * 100.0);
                    if !arg.is_empty() {
                        self.refused += 1;
                    }
                }
            },
            // Any abbreviation down to :noh, as in Vim.
            n if n.len() >= 3 && "nohlsearch".starts_with(n) => self.hide_matches(),
            "h" | "help" => {
                self.mode = Mode::Help;
                self.help_scroll = 0;
            }
            _ => match name.parse::<usize>() {
                Ok(page) => {
                    self.on_canvas = false;
                    let page = page.saturating_sub(1).min(self.view.pages.len().saturating_sub(1));
                    let page = self.view.nearest_laid_out(page);
                    self.cursor = self.goto_page(page);
                    self.view.show_page(page);
                    self.follow_cursor();
                }
                Err(_) => self.fail(format!("not a command: {cmd}")),
            },
        }
    }

    /// Lays the pages out by `spec`, a preset or as `Layout::parse` reads
    /// it, keeping the cursor where it is on screen, or moving it to the
    /// nearest page laid out; with no spec, says how they are laid out.
    fn set_layout(&mut self, spec: &str) {
        let n = self.view.pages.len();
        let layout = match spec {
            "" => {
                self.message = format!("layout: {}", self.layout_name());
                return;
            }
            "v" | "vertical" => Layout::vertical(n),
            "h" | "horizontal" => Layout::horizontal(n),
            // Also as `:layout` alone names them, as in `3 columns`.
            _ => match spec.strip_suffix("columns").unwrap_or(spec).trim_end().parse().ok().filter(|&k| k > 0) {
                Some(k) => Layout::columns(n, k),
                None => match Layout::parse(spec, n) {
                    Ok(layout) => layout,
                    Err(e) => {
                        self.fail(format!("layout: {e}"));
                        return;
                    }
                },
            },
        };
        let on_screen = self.cursor_world().map(|r| r.center() - self.view.center);
        self.view.set_layout(layout);
        self.text.hidden = (0..n).map(|p| !self.view.laid_out(p)).collect();
        match on_screen.zip(self.cursor_world()) {
            Some((off, r)) => {
                self.view.center = r.center() - off;
                self.view.scroll(Vec2::ZERO);
            }
            None if on_screen.is_some() => {
                // To the page laid out next, and to the text from there once
                // it is read, or with none after, to the text before.
                let page = self.view.nearest_laid_out(self.cursor.page);
                let text = if page < self.cursor.page { self.text.last_until(page) } else { self.text_from(page) };
                if let Some(p) = text {
                    self.cursor = p;
                }
                self.view.show_page(if self.text.is_valid(self.cursor) { self.cursor.page } else { page });
            }
            None => self.view.show_page(self.view.current_page()),
        }
        self.follow_cursor();
    }

    fn layout_name(&self) -> String {
        let (n, layout) = (self.view.pages.len(), self.view.layout());
        if *layout == Layout::vertical(n) {
            "vertical".into()
        } else if *layout == Layout::horizontal(n) {
            "horizontal".into()
        } else if *layout == Layout::columns(n, layout.column_count()) {
            format!("{} columns", layout.column_count())
        } else {
            // A page alone as a range, as a number alone is of columns.
            let spec = layout.spec();
            if spec.parse::<usize>().is_ok() { format!("{spec}-{spec}") } else { spec }
        }
    }

    /// Everything to draw over the pages, seen as the view is drawn as it
    /// glides to its own: as `drawn`, blurred back to `trail`.
    pub fn shapes(&self, drawn: Drawn, trail: Drawn) -> Vec<Shape> {
        self.shapes_in(&self.view, self.cursor, true, drawn, trail)
    }

    /// As `shapes`, for window `i`. Only the current one shows the
    /// selection and the match of a search being typed.
    pub fn window_shapes(&self, i: usize, drawn: Drawn, trail: Drawn) -> Vec<Shape> {
        match self.windows.get(i).filter(|_| i != self.current) {
            Some(w) if w.on_canvas => self.canvas_shapes(&w.canvas_view, w.canvas_cursor, false, drawn, trail),
            Some(w) => self.shapes_in(&w.view, w.cursor, false, drawn, trail),
            None if self.on_canvas => self.canvas_shapes(&self.canvas_view, self.canvas_cursor, true, drawn, trail),
            None => self.shapes(drawn, trail),
        }
    }

    fn shapes_in(&self, view: &View, cursor: Pos, current: bool, drawn: Drawn, trail: Drawn) -> Vec<Shape> {
        let mut out = Vec::new();
        // Only what is shown, as each is drawn as many times as it blurs.
        let shows = |page: usize, r: Rect| {
            view.laid_out(page) && view.shows_rect_from(view.rect_to_world(page, r), drawn, trail)
        };
        for (i, a) in self.annots.iter().enumerate() {
            if self.editing == Some(i) {
                continue;
            }
            match &a.kind {
                AnnotKind::Highlight { quads } if view.shows_from(a.page, drawn, trail) => {
                    for q in quads {
                        out.push(Shape::Highlight { page: a.page, quad: *q, color: a.color, z: 1.0 });
                    }
                }
                // A note may reach past the bottom of its page.
                AnnotKind::Note { at, width, text, size, anchor } if shows(a.page, note_bounds(*at, *width, text, *size, *anchor)) => {
                    note_shapes(&mut out, a.page, *at, *width, text, *size, *anchor, a.color)
                }
                _ => {}
            }
        }
        // A search being typed shows its matches instead, and a jump does
        // in its own window, the only one it labels.
        let needle = match self.mode {
            Mode::Jump if current => None,
            Mode::Search { .. } if !self.line.is_empty() => Some(&self.line),
            _ if self.matches_shown => self.last_search.as_ref().map(|(s, _)| s),
            _ => None,
        };
        if let Some(needle) = needle {
            let at_cursor = |&(a, b): &(Pos, Pos)| a <= cursor && cursor <= b;
            let here = || self.text.matches(cursor.page, needle).into_iter().find(at_cursor);
            let found = self.preview.filter(|_| current).or_else(here);
            // Over highlights, under notes, which hide the text below them.
            for page in (0..view.pages.len()).filter(|&p| view.shows_from(p, drawn, trail)) {
                for m @ (a, b) in self.text.matches(page, needle) {
                    let fill = if Some(m) == found { CURRENT_MATCH_FILL } else { MATCH_FILL };
                    for (page, quad) in self.text.line_quads(a, b) {
                        out.push(Shape::Quad { page, quad, color: fill, z: 1.5 });
                        out.push(Shape::Outline { page, quad, color: MATCH, z: 1.5 });
                    }
                }
            }
        }
        // Not in a window leaving its page out, over the top of the layout.
        if let Some((page, at, width, anchor)) = self.insert.filter(|&(page, ..)| view.laid_out(page)) {
            // A note edited keeps its own color.
            let color = self.editing.map_or(PALETTE[self.color].ink, |i| self.annots[i].color);
            let written = self.written();
            note_shapes(&mut out, page, at, width, &written, NOTE_SIZE, anchor, color);
            // What is composed underlined, and the text cursor after the
            // text, wrapped as it will be written rather than with it.
            if let Some(Shape::Text { text, underline, .. }) = out.last_mut() {
                *underline = wrapped_at(&written, text, self.line.len())..text.len();
                text.push('|');
            }
        }
        // Only in the window it is placed in, as a selection is.
        if let Some(p) = self.placing.filter(|_| current) {
            let rect = p.rect();
            let [ul, lr] = [rect.min, rect.max];
            let quad = Quad { ul, ur: Vec2::new(lr.x, ul.y), ll: Vec2::new(ul.x, lr.y), lr };
            out.push(Shape::Quad { page: p.page, quad, color: PLACING, z: 4.0 });
            out.push(Shape::Outline { page: p.page, quad, color: PLACING_EDGE, z: 4.0 });
            if let Some(from) = p.anchor {
                let [r, g, b] = PALETTE[self.color].ink;
                out.push(Shape::Line { page: p.page, from, to: leader_end(rect, from), color: [r, g, b, 1.0], z: 4.0 });
            }
            // The cell the cursor is on, while an area is marked.
            if p.mark.is_some() {
                let [ul, lr] = [p.at, p.at + CELL];
                let quad = Quad { ul, ur: Vec2::new(lr.x, ul.y), ll: Vec2::new(ul.x, lr.y), lr };
                out.push(Shape::Quad { page: p.page, quad, color: CURSOR, z: 4.5 });
            }
        }
        if current && self.selecting().is_some() {
            let (a, b) = self.selection();
            for (page, quad) in self.text.line_quads(a, b) {
                out.push(Shape::Quad { page, quad, color: SELECTION, z: 4.0 });
            }
        }
        if current && self.mode == Mode::Jump {
            self.jump_shapes(&mut out, view);
        }
        out
    }

    /// The matches a jump labels, and after each its label, or once the
    /// first letter of a label of two is typed, the second of those
    /// starting with it.
    fn jump_shapes(&self, out: &mut Vec<Shape>, view: &View) {
        let size = LABEL_SIZE / view.zoom;
        let pad = size * 0.15;
        let vp = view.viewport();
        // A label can be wider than the way to the next match, and cover
        // its label: the nearer is drawn later, on top.
        for (i, (label, a, b)) in self.jump.targets.iter().enumerate().rev() {
            // The nearest is where Enter goes.
            let fill = if i == 0 { CURRENT_MATCH_FILL } else { MATCH_FILL };
            for (page, quad) in self.text.line_quads(*a, *b) {
                out.push(Shape::Quad { page, quad, color: fill, z: 1.5 });
                out.push(Shape::Outline { page, quad, color: MATCH, z: 1.5 });
            }
            let shown = match self.jump.prefix {
                Some(first) => match label.strip_prefix(first) {
                    Some(rest) => rest,
                    None => continue,
                },
                None if label.is_empty() => continue,
                None => label.as_str(),
            };
            let Some(g) = self.text.glyph(*b) else { continue };
            let width = shown.chars().count() as f32 * CHAR_WIDTH * size;
            let rect = label_rect(&g.quad, Vec2::new(width + 2.0 * pad, size * 1.2));
            // On screen, as its match starts, even where that ends off it.
            let screen = Rect::from_corners(view.to_page(b.page, vp.min), view.to_page(b.page, vp.max));
            let rect = moved_into(rect, screen);
            out.push(Shape::Rect { page: b.page, rect, color: LABEL_FILL, z: 5.0 });
            // As high as its background, so that each label is drawn whole,
            // rather than the letters of all over the backgrounds of all.
            let (at, text) = (rect.min + Vec2::new(pad, size * 0.1), shown.to_owned());
            out.push(Shape::Text { page: b.page, at, text, underline: 0..0, size, color: LABEL_INK, z: 5.0 });
        }
    }

    /// The page and quad of the glyph at the cursor, if it is shown.
    pub fn cursor_quad(&self) -> Option<(usize, Quad)> {
        let g = self.text.glyph(self.cursor).filter(|_| !self.on_canvas && !matches!(self.mode, Mode::Insert | Mode::Place | Mode::Clip))?;
        Some((self.cursor.page, g.quad))
    }

    /// The corners of the cursor shown, in world positions of what the
    /// current window shows.
    pub fn cursor_corners(&self) -> Option<[Vec2; 4]> {
        if !self.on_canvas {
            let (page, q) = self.cursor_quad()?;
            return Some([q.ul, q.ur, q.lr, q.ll].map(|p| self.view.to_world(page, p)));
        }
        if self.mode == Mode::Insert {
            return None;
        }
        let r = self.canvas_cursor_world();
        Some([Vec2::new(r.min.x, r.max.y), r.max, Vec2::new(r.max.x, r.min.y), r.min])
    }

    pub fn status(&self) -> (String, String) {
        let left = match self.mode {
            Mode::Command => format!(":{}{}", self.line, self.preedit),
            Mode::Search { forward } => format!("{}{}{}", if forward { '/' } else { '?' }, self.line, self.preedit),
            Mode::Jump => format!("jump: {}", self.jump.needle),
            _ if !self.message.is_empty() => self.message.clone(),
            Mode::Help => "-- HELP --".into(),
            Mode::Visual { line: false } => "-- VISUAL --".into(),
            Mode::Visual { line: true } => "-- VISUAL LINE --".into(),
            Mode::Place if self.placing.is_some_and(|p| p.mark.is_some()) => "-- PLACE AREA -- (v keeps it, Enter writes)".into(),
            Mode::Place => "-- PLACE -- (h j k l move, v marks an area, Enter writes)".into(),
            Mode::Insert => "-- INSERT -- (Esc to finish)".into(),
            Mode::Move => "-- MOVE -- (h j k l move it, + - size it, Enter or Esc drops it)".into(),
            Mode::Clip => "-- CLIP -- (h j k l size it, o other corner, y clips it)".into(),
            Mode::Normal => String::new(),
        };
        // The first letter of a label of two typed, with a command begun
        // rather than among the letters to match.
        let label = self.jump.prefix.filter(|_| self.mode == Mode::Jump).map(String::from).unwrap_or_default();
        let pending = format!("{}{}{label}", self.count.map(|c| c.to_string()).unwrap_or_default(), self.pending);
        // Once split, each window's status line says where it is instead.
        let ruler = if self.window_count() == 1 { format!("  {}", self.window_ruler(0)) } else { String::new() };
        let right = format!(
            "{pending:>4}  {}{ruler}{}",
            PALETTE[self.color].name,
            if self.dirty() { "  [+]" } else { "" }
        );
        (left, right)
    }

    /// Where window `i` is in the document: the page and the zoom.
    pub fn window_ruler(&self, i: usize) -> String {
        let (view, cursor, canvas) = match self.windows.get(i).filter(|_| i != self.current) {
            Some(w) => (&w.view, w.cursor, w.on_canvas.then_some(&w.canvas_view)),
            None => (&self.view, self.cursor, self.on_canvas.then_some(&self.canvas_view)),
        };
        if let Some(view) = canvas {
            return format!("canvas  {:.0}%", view.zoom * 100.0);
        }
        format!("{}/{}  {:.0}%", self.page_in(view, cursor) + 1, view.pages.len(), view.zoom * 100.0)
    }
}

/// Where `k` moves a box of `size` at `at` on the grid of cells inside
/// `bounds`, by `n` cells or to an edge, `gg` once its first `g` is typed;
/// none if `k` moves none.
fn grid_motion(k: Key, at: Vec2, size: Vec2, bounds: Rect, n: f32, gg: bool) -> Option<Vec2> {
    let (x, y) = (Vec2::X * CELL * n, Vec2::Y * CELL * n);
    Some(match k {
        Key::Char('h') | Key::Left => at - x,
        Key::Char('l') | Key::Right => at + x,
        Key::Char('k') | Key::Up => at - y,
        Key::Char('j') | Key::Down => at + y,
        Key::Char('H') => at - x * CELL_JUMP,
        Key::Char('L') => at + x * CELL_JUMP,
        Key::Char('K') => at - y * CELL_JUMP,
        Key::Char('J') => at + y * CELL_JUMP,
        Key::Char('0') => Vec2::new(bounds.min.x, at.y),
        Key::Char('$') => Vec2::new(bounds.max.x - size.x, at.y),
        Key::Char('g') if gg => Vec2::new(at.x, bounds.min.y),
        Key::Char('G') => Vec2::new(at.x, bounds.max.y - size.y),
        _ => return None,
    })
}

/// Labels for `n` places, of `keys` alone or two of them, as few of two
/// as will do, the first of those of one; as many of two as there are
/// when they will not do for all.
fn labels(keys: &[char], n: usize) -> Vec<String> {
    let k = keys.len();
    // Letters alone that leave the others enough to start labels of two.
    let single = if n <= k {
        n
    } else if k < 2 {
        k
    } else {
        (k * k).saturating_sub(n) / (k - 1)
    };
    let (single, first) = keys.split_at(single);
    let pairs = first.iter().flat_map(|&a| keys.iter().map(move |&b| format!("{a}{b}")));
    single.iter().map(|c| c.to_string()).chain(pairs).take(n).collect()
}

/// Where a label of `size` goes after the glyph of `q`: past its end
/// along the text, and from its top down across it, so that it covers
/// what follows rather than the glyph, however the text is turned.
fn label_rect(q: &Quad, size: Vec2) -> Rect {
    let (along, down) = (q.ur - q.ul, q.ll - q.ul);
    // On the axis nearer the text's way, the label goes on along it; on
    // the other, down across it.
    let level = along.x.abs() >= along.y.abs();
    let way = Vec2::ONE.copysign(if level { Vec2::new(along.x, down.y) } else { Vec2::new(down.x, along.y) });
    let r = q.bbox();
    let side = |way: f32, lo: f32, hi: f32, past: bool| if (way > 0.0) == past { hi } else { lo };
    let at = Vec2::new(side(way.x, r.min.x, r.max.x, level), side(way.y, r.min.y, r.max.y, !level));
    Rect::from_corners(at, at + size * way)
}

/// `r` moved as little as puts it inside `bounds`, or where it is the
/// larger, at their least x or y.
fn moved_into(r: Rect, bounds: Rect) -> Rect {
    let by = (bounds.max - r.max).min(Vec2::ZERO).max(bounds.min - r.min);
    Rect { min: r.min + by, max: r.max + by }
}

/// Where byte `i` of `text` is in `wrapped`, its lines as `wrap` gives
/// them joined: the same letters, but for a space where a line breaks
/// and the breaks within a word.
fn wrapped_at(text: &str, wrapped: &str, i: usize) -> usize {
    let mut from = text[..i].chars().peekable();
    // At a break within a word, on the line after it.
    let next = text[i..].chars().next().filter(|&c| c != ' ' && c != '\n');
    for (j, c) in wrapped.char_indices() {
        match from.peek() {
            None if c == '\n' && next.is_some() => return j + 1,
            None => return j,
            Some(&d) if d == c || (d == ' ' && c == '\n') => {
                from.next();
            }
            // A break within a word, which `text` lacks.
            _ => {}
        }
    }
    wrapped.len()
}

/// What a note covers, with the line to its anchor.
fn note_bounds(at: Vec2, width: f32, text: &str, size: f32, anchor: Option<Vec2>) -> Rect {
    let r = note_rect(at, width, text, size);
    anchor.map_or(r, |a| Rect { min: r.min.min(a), max: r.max.max(a) })
}

/// A note, all of it at one z, so that each is drawn whole over those
/// before it, as the PDF draws them: the note being written, drawn
/// last, hides the text of any it grows over.
#[allow(clippy::too_many_arguments)]
fn note_shapes(out: &mut Vec<Shape>, page: usize, at: Vec2, width: f32, text: &str, size: f32, anchor: Option<Vec2>, color: [f32; 3]) {
    let rect = note_rect(at, width, text, size);
    out.push(Shape::Rect { page, rect, color: NOTE_BACKGROUND, z: 2.0 });
    let [r, g, b] = color;
    if let Some(from) = anchor {
        out.push(Shape::Line { page, from, to: leader_end(rect, from), color: [r, g, b, 1.0], z: 2.0 });
    }
    let border = Rect::from_corners(rect.min, Vec2::new(rect.min.x + 1.0, rect.max.y));
    out.push(Shape::Rect { page, rect: border, color: [r, g, b, 1.0], z: 2.0 });
    let pad = Vec2::splat(crate::annot::NOTE_PADDING);
    out.push(Shape::Text { page, at: at + pad, text: wrap(text, width, size).join("\n"), underline: 0..0, size, color, z: 2.0 });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Glyph;

    fn sample_text() -> PageText {
        let mut t = PageText::default();
        for (li, s) in ["alpha beta gamma", "delta epsilon"].iter().enumerate() {
            let y = 100.0 + li as f32 * 12.0;
            t.push_line(0, s.chars().enumerate().map(|(i, c)| {
                let x = 50.0 + i as f32 * 6.0;
                let v = |x, y| Vec2::new(x, y);
                Glyph { c, quad: Quad { ul: v(x, y), ur: v(x + 6.0, y), ll: v(x, y + 10.0), lr: v(x + 6.0, y + 10.0) } }
            }));
        }
        t
    }

    /// Pages of 600x800pt in a 624x400 viewport; `text[i]` says whether
    /// page `i` has the sample text or none, like a scanned figure.
    pub(super) fn editor_pages(text: &[bool]) -> Editor {
        let mut e = Editor::default();
        let page = PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        e.open(vec![page; text.len()], vec![], Vec::new(), Vec2::new(624.0, 400.0));
        for (p, &has_text) in text.iter().enumerate() {
            e.set_text(p, if has_text { sample_text() } else { PageText::default() });
        }
        e
    }

    pub(super) fn editor() -> Editor {
        editor_pages(&[true, true])
    }

    /// One page with lines as `text_with` lays them out.
    pub(super) fn editor_with(lines: &[(&str, f32, f32)]) -> Editor {
        let mut e = Editor::default();
        let page = PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        e.open(vec![page], vec![], Vec::new(), Vec2::new(624.0, 400.0));
        e.set_text(0, text_with(lines));
        e
    }

    /// Lines starting at the given points. Letters are 6pt wide and
    /// spaces 3pt, like the spaces MuPDF puts between words.
    fn text_with(lines: &[(&str, f32, f32)]) -> PageText {
        let mut t = PageText::default();
        for (li, &(s, mut x, y)) in lines.iter().enumerate() {
            let glyphs: Vec<Glyph> = s
                .chars()
                .map(|c| {
                    let w = if c == ' ' { 3.0 } else { 6.0 };
                    let v = |x, y| Vec2::new(x, y);
                    let quad = Quad { ul: v(x, y), ur: v(x + w, y), ll: v(x, y + 10.0), lr: v(x + w, y + 10.0) };
                    x += w;
                    Glyph { c, quad }
                })
                .collect();
            t.push_line(li as u32, glyphs);
        }
        t
    }

    pub(super) fn keys(e: &mut Editor, s: &str) -> Vec<Effect> {
        s.chars()
            .flat_map(|c| {
                let k = match c {
                    '\x1b' => Key::Esc,
                    '\n' => Key::Enter,
                    '\u{8}' => Key::Backspace,
                    c => Key::Char(c),
                };
                e.key(k)
            })
            .collect()
    }

    #[test]
    fn counts_and_motions() {
        let mut e = editor();
        keys(&mut e, "2w");
        assert_eq!(e.cursor, Pos { page: 0, idx: 11 });
        keys(&mut e, "j");
        assert_eq!(e.cursor.page, 0);
        assert_eq!(e.text.glyph(e.cursor).unwrap().c, 'o');
        keys(&mut e, "2gg");
        assert_eq!(e.cursor, Pos { page: 1, idx: 0 });
        keys(&mut e, "gg");
        assert_eq!(e.cursor, Pos { page: 0, idx: 0 });
    }

    /// How many times the keys typed are refused.
    pub(super) fn refused(e: &mut Editor, s: &str) -> u64 {
        let before = e.refused;
        keys(e, s);
        e.refused - before
    }

    #[test]
    fn motions_going_nowhere_are_refused() {
        let mut e = editor();
        assert_eq!(refused(&mut e, "h"), 1);
        assert_eq!(refused(&mut e, "l"), 0);
        // Already where they go.
        assert_eq!(refused(&mut e, "00gg"), 0);
        assert_eq!(refused(&mut e, "n]a"), 2);
        // Once, not for each of the count.
        assert_eq!(refused(&mut e, "3]a"), 1);
        assert_eq!(refused(&mut e, "/nowhere\nn"), 2);
        assert_eq!(refused(&mut e, "G$l"), 1);
    }

    #[test]
    fn finds_letters_on_the_line() {
        // "alpha beta gamma": a at 4, 9, 12 and 15.
        let mut e = editor();
        let at = |e: &mut Editor, s: &str| {
            keys(e, s);
            e.cursor.idx
        };
        assert_eq!(at(&mut e, "fa"), 4);
        assert_eq!(at(&mut e, ";"), 9);
        assert_eq!(at(&mut e, ","), 4);
        assert_eq!(at(&mut e, "2ta"), 11);
        // Past the one next to it, as Vim's ; is, but not with a count.
        assert_eq!(at(&mut e, ";"), 14);
        assert_eq!(at(&mut e, "3h2;"), 14);
        assert_eq!(at(&mut e, "Fb"), 6);
        assert_eq!(at(&mut e, "Tl"), 2);
        assert_eq!(at(&mut e, ","), 2);
        // Each refused once, the count and all, going nowhere.
        assert_eq!(refused(&mut e, "fd5fa"), 2);
        assert_eq!(refused(&mut e, "Fa;"), 1);
        assert_eq!(e.cursor.idx, 0);
        // Taken as the letter, not a key of its own, and in a selection.
        keys(&mut e, "0vf ");
        assert_eq!((e.mode, e.cursor.idx), (Mode::Visual { line: false }, 5));
        assert_eq!(refused(&mut editor(), ";"), 1);
    }

    #[test]
    fn labels_are_of_one_letter_while_they_will_do() {
        let keys: Vec<char> = "abc".chars().collect();
        assert_eq!(labels(&keys, 2), ["a", "b"]);
        assert_eq!(labels(&keys, 3), ["a", "b", "c"]);
        // As many alone as leave enough to start labels of two.
        assert_eq!(labels(&keys, 5), ["a", "b", "ca", "cb", "cc"]);
        assert_eq!(labels(&keys, 7), ["a", "ba", "bb", "bc", "ca", "cb", "cc"]);
        assert_eq!(labels(&keys, 10).len(), 9);
        assert_eq!(labels(&['a'], 3), ["a"]);
        assert!(labels(&[], 3).is_empty());
    }

    fn label_of(e: &Editor, idx: usize) -> String {
        e.jump.targets.iter().find(|t| t.1.idx == idx).map(|t| t.0.clone()).unwrap()
    }

    #[test]
    fn jumps_to_a_match_on_screen_by_its_label() {
        // "alpha beta gamma", "delta epsilon": "ta" in beta and delta.
        let mut e = editor();
        keys(&mut e, "sta");
        assert_eq!(e.mode, Mode::Jump);
        let found: Vec<usize> = e.jump.targets.iter().map(|t| t.1.idx).collect();
        // Both pages show the text; the nearest first, the line below.
        assert_eq!(&found[..2], [19, 8]);
        let label = label_of(&e, 8);
        keys(&mut e, &label);
        assert_eq!((e.mode, e.cursor.idx), (Mode::Normal, 8));
        // Not to the match at the cursor; Enter to the nearest, Esc nowhere.
        keys(&mut e, "sta");
        assert!(e.jump.targets.iter().all(|t| t.1 != e.cursor));
        keys(&mut e, "\n");
        assert_eq!(e.cursor.idx, 19);
        keys(&mut e, "sta\x1b");
        assert_eq!((e.mode, e.cursor.idx), (Mode::Normal, 19));
    }

    #[test]
    fn labels_are_never_letters_typed_on_to_match() {
        // After "a": "l" in alpha, "m" in gamma, " " and the line break.
        let mut e = editor();
        keys(&mut e, "sa");
        let labels: Vec<&str> = e.jump.targets.iter().map(|t| t.0.as_str()).collect();
        assert!(labels.iter().all(|l| !l.starts_with(['l', 'm'])), "{labels:?}");
        keys(&mut e, "l");
        assert_eq!((e.mode, e.jump.needle.as_str()), (Mode::Jump, "al"));
        // In capitals, a label is typed on as the search does.
        keys(&mut e, "\x1bsA");
        assert_eq!(e.jump.needle, "A");
        assert_eq!(refused(&mut e, "z"), 1);
        assert_eq!(e.jump.needle, "A");
        // Back over what was typed, and out.
        assert_eq!(refused(&mut e, "\u{8}"), 0);
        keys(&mut e, "\u{8}");
        assert_eq!(e.mode, Mode::Normal);
    }

    #[test]
    fn jumps_take_labels_of_two_letters_with_many_matches() {
        let line = "x ".repeat(40);
        let mut e = editor_with(&[(&line, 20.0, 100.0)]);
        keys(&mut e, "sx");
        // All but the one at the cursor.
        assert_eq!(e.jump.targets.len(), 39);
        let (label, at) = e.jump.targets.iter().map(|t| (t.0.clone(), t.1.idx)).find(|t| t.0.len() == 2).unwrap();
        keys(&mut e, &label[..1]);
        assert_eq!(e.jump.prefix, label.chars().next());
        // The first letter is taken back, and typed again.
        keys(&mut e, "\u{8}");
        assert_eq!((e.mode, e.jump.prefix), (Mode::Jump, None));
        keys(&mut e, &label[..1]);
        // A second letter no label has is refused.
        assert_eq!(refused(&mut e, "X"), 1);
        keys(&mut e, &label[1..]);
        assert_eq!((e.mode, e.cursor.idx), (Mode::Normal, at));
    }

    #[test]
    fn jumps_show_the_first_letter_of_a_label_apart_from_the_letters_to_match() {
        let line = "x ".repeat(40);
        let mut e = editor_with(&[(&line, 20.0, 100.0)]);
        keys(&mut e, "sx");
        let label = e.jump.targets.iter().map(|t| t.0.clone()).find(|l| l.len() == 2).unwrap();
        keys(&mut e, &label[..1]);
        let (left, right) = e.status();
        assert_eq!((left.as_str(), &right[..4]), ("jump: x", format!("{:>4}", &label[..1]).as_str()));
        keys(&mut e, "\x1b");
        assert_eq!(&e.status().1[..4], "    ");
    }

    /// The labels' backgrounds and letters, in the order the app draws
    /// them: by z, and as given where it is the same.
    fn labels_drawn(e: &Editor) -> Vec<Shape> {
        let still = Drawn::still(e.view.center);
        let mut shapes = e.shapes(still, still);
        shapes.sort_by(|a, b| a.z().total_cmp(&b.z()));
        shapes.retain(|s| matches!(s, Shape::Rect { color: LABEL_FILL, .. } | Shape::Text { color: LABEL_INK, .. }));
        shapes
    }

    #[test]
    fn jump_labels_are_drawn_whole_the_nearest_on_top() {
        // Letters 6pt apart, closer than labels of two are wide.
        let mut e = editor_with(&[(&"x".repeat(40), 20.0, 100.0)]);
        keys(&mut e, "sx");
        let drawn = labels_drawn(&e);
        let rects: Vec<Rect> = drawn.iter().filter_map(|s| if let Shape::Rect { rect, .. } = s { Some(*rect) } else { None }).collect();
        assert!(rects.windows(2).any(|r| r[0].max.x > r[1].min.x), "{rects:?}");
        // Each label's letters straight over its own background.
        assert_eq!(drawn.len(), 2 * e.jump.targets.len());
        assert!(drawn.chunks(2).all(|l| matches!(l, [Shape::Rect { .. }, Shape::Text { .. }])));
        let Some(Shape::Text { text, .. }) = drawn.last() else { panic!() };
        assert_eq!(*text, e.jump.targets[0].0);
    }

    /// Where each label of a jump is drawn, by the index of its match's
    /// last glyph.
    fn label_rects(e: &Editor) -> Vec<(usize, Rect)> {
        let drawn = labels_drawn(e);
        let label = |t: &str| e.jump.targets.iter().find(|j| j.0 == t).unwrap().2.idx;
        let at = |l: &[Shape]| match l {
            [Shape::Rect { rect, .. }, Shape::Text { text, .. }] => (label(text), *rect),
            _ => panic!(),
        };
        drawn.chunks(2).map(at).collect()
    }

    #[test]
    fn jump_labels_go_after_their_match_however_the_text_is_turned() {
        let mut e = editor_with(&[("x", 400.0, 200.0)]);
        let mut t = e.text.page(0).unwrap().clone();
        let v = |x, y| Vec2::new(x, y);
        // Upside down, read leftwards, and read upwards, as down a margin.
        t.push_line(1, "zebra".chars().enumerate().map(|(i, c)| {
            let x = 300.0 - i as f32 * 6.0;
            Glyph { c, quad: Quad { ul: v(x, 110.0), ur: v(x - 6.0, 110.0), ll: v(x, 100.0), lr: v(x - 6.0, 100.0) } }
        }));
        t.push_line(2, "zebra".chars().enumerate().map(|(i, c)| {
            let y = 300.0 - i as f32 * 6.0;
            Glyph { c, quad: Quad { ul: v(20.0, y), ur: v(20.0, y - 6.0), ll: v(30.0, y), lr: v(30.0, y - 6.0) } }
        }));
        e.set_text(0, t);
        keys(&mut e, "szeb");
        let glyph = |i: usize| e.text.page(0).unwrap().glyphs[i].quad.bbox();
        let rects = label_rects(&e);
        assert_eq!(rects.len(), 2);
        for (end, r) in rects {
            let b = glyph(end);
            match end {
                // Left of the b, as high as it.
                3 => assert!(r.max.x == b.min.x && r.max.y == b.max.y, "{r:?} {b:?}"),
                // Above the b, as far left.
                8 => assert!(r.max.y == b.min.y && r.min.x == b.min.x, "{r:?} {b:?}"),
                _ => panic!("{end}"),
            }
        }
    }

    #[test]
    fn jumps_take_a_paste_on_one_line_as_a_search_does() {
        // "gamma", "delta" copied across the line break between them.
        let mut e = editor();
        keys(&mut e, "s");
        let before = e.refused;
        e.paste("gamma\r\ndelta\n");
        assert_eq!((e.refused, e.jump.needle.as_str()), (before, "gamma delta"));
        assert!(!e.jump.targets.is_empty() && e.jump.targets.iter().all(|t| t.1.idx == 11));
        keys(&mut e, "\x1bs");
        e.paste("beta\tgamma");
        assert_eq!(e.jump.needle, "beta gamma");
    }

    #[test]
    fn jumps_go_to_the_nearest_match_with_no_letter_left_for_labels() {
        // Every letter comes after an x.
        let line: String = ('a'..='z').map(|c| format!("x{c} ")).collect();
        let mut e = editor_with(&[(&line, 20.0, 100.0)]);
        keys(&mut e, "sx");
        // Shown with no labels, and Enter still goes to the nearest.
        assert_eq!(e.jump.targets.len(), 26);
        assert!(e.jump.targets.iter().all(|t| t.0.is_empty()));
        let d = Drawn::still(e.view.center);
        let shapes = e.shapes(d, d);
        assert!(!shapes.iter().any(|s| matches!(s, Shape::Rect { color: LABEL_FILL, .. })));
        assert_eq!(shapes.iter().filter(|s| matches!(s, Shape::Outline { .. })).count(), 26);
        keys(&mut e, "\n");
        assert_eq!((e.mode, e.cursor.idx), (Mode::Normal, 3));
    }

    #[test]
    fn jumps_keep_the_first_letter_of_a_label_as_text_is_read() {
        let mut e = Editor::default();
        let page = PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        e.open(vec![page; 2], vec![], Vec::new(), Vec2::new(624.0, 400.0));
        e.set_text(0, text_with(&[(&"x ".repeat(40), 20.0, 100.0)]));
        keys(&mut e, ":zoom 40\nsx");
        let (label, at) = e.jump.targets.iter().map(|t| (t.0.clone(), t.1)).find(|t| t.0.len() == 2).unwrap();
        keys(&mut e, &label[..1]);
        // The page below, on screen, read with none of the matches.
        assert!(e.view.shows(1));
        e.set_text(1, sample_text());
        keys(&mut e, &label[1..]);
        assert_eq!((e.mode, e.cursor), (Mode::Normal, at));
    }

    #[test]
    fn jumps_label_the_matches_on_the_current_window_only() {
        let mut e = editor();
        keys(&mut e, ":sp\nJsta");
        let targets = e.jump.targets.clone();
        assert!(!targets.is_empty() && targets.iter().all(|t| t.1.page == 1), "{targets:?}");
        // Not those of the other window, on the first page, made smaller.
        e.resize_window(0, Vec2::new(624.0, 300.0));
        assert_eq!(e.jump.targets, targets);
    }

    #[test]
    fn jumps_leave_the_matches_shown_in_other_windows() {
        let mut e = editor();
        keys(&mut e, "/beta\n:sp\n");
        let outlines = |e: &Editor, i: usize| {
            let still = Drawn::still(e.window_view(i).center);
            e.window_shapes(i, still, still).iter().filter(|s| matches!(s, Shape::Outline { .. })).count()
        };
        let (current, other) = (e.current_window(), 1 - e.current_window());
        let shown = outlines(&e, other);
        assert!(shown > 0);
        // Only the jump's own in its window.
        keys(&mut e, "sgam");
        assert_eq!(outlines(&e, other), shown);
        assert_eq!(outlines(&e, current), e.jump.targets.len());
    }

    #[test]
    fn jump_labels_stay_on_screen() {
        // The screen's top at y 104 and its right at x 300: "zebu" across
        // the top, its glyphs from 100 down, and "zebra" from 296, its z
        // but not its b on screen.
        let mut e = editor_with(&[("zebu", 100.0, 100.0), ("x", 20.0, 150.0), ("zebra", 296.0, 200.0)]);
        keys(&mut e, "j");
        let corner = e.view.to_world(0, Vec2::new(300.0, 104.0));
        e.view.center = corner - e.view.size / 2.0;
        keys(&mut e, "szeb");
        let vp = e.view.viewport();
        let screen = Rect::from_corners(e.view.to_page(0, vp.min), e.view.to_page(0, vp.max));
        let rects = label_rects(&e);
        assert_eq!(rects.len(), 2);
        for (_, r) in rects {
            assert!(r.min.cmpge(screen.min - 1e-3).all() && r.max.cmple(screen.max + 1e-3).all(), "{r:?} {screen:?}");
        }
    }

    #[test]
    fn repeats_the_letter_looked_for_last_found_or_not() {
        // "alpha beta gamma": a at 4, 9, 12 and 15.
        let mut e = editor();
        assert_eq!(refused(&mut e, "fafq;"), 2);
        assert_eq!(e.cursor.idx, 4);
    }

    #[test]
    fn errors_are_refused_and_notices_are_not() {
        let mut e = editor();
        assert_eq!(refused(&mut e, "\"q"), 1);
        assert_eq!(refused(&mut e, "x"), 1);
        assert_eq!(refused(&mut e, "cg"), 1);
        assert_eq!(refused(&mut e, "cq"), 1);
        assert_eq!(refused(&mut e, "ag"), 1);
        assert_eq!(refused(&mut e, "u"), 1);
        assert_eq!(refused(&mut e, ":nope\n"), 1);
        assert_eq!(refused(&mut e, ":color nope\n"), 1);
        assert_eq!(refused(&mut e, ":zoom nope\n"), 1);
        assert_eq!(refused(&mut e, ":zoom nan\n"), 1);
        assert_eq!(refused(&mut e, ":clear\n"), 1);
        assert_eq!(refused(&mut e, "\"g:color\n:zoom\n:layout\n"), 0);
        assert_eq!(refused(&mut e, "vesvey"), 0);
        assert_eq!(refused(&mut e, "veaa\x1b"), 1);
        assert_eq!(refused(&mut e, "veax\x1b"), 1);
        assert_eq!(refused(&mut e, "veag"), 0);
        // Deleted, and back.
        assert_eq!(refused(&mut e, "xu"), 0);
        let before = e.refused;
        e.paste("text");
        assert_eq!(e.refused, before + 1);
        assert!(!e.may_close());
        assert_eq!(e.refused, before + 2);
        e.saved(Err("disk full".into()));
        assert_eq!(e.refused, before + 3);
        e.saved(Ok((e.annots.clone(), e.canvas.clone())));
        assert_eq!(e.refused, before + 3);
    }

    #[test]
    fn searches_are_refused_only_finding_nothing() {
        let mut e = editor_pages(&[true]);
        assert_eq!(refused(&mut e, "/\n"), 1);
        assert_eq!(e.message, "no previous search");
        // Around to the one match, at the cursor, and with the matches
        // hidden, shown again.
        assert_eq!(refused(&mut e, "/gamma\nn:noh\nN"), 0);
        assert_eq!((e.cursor, e.matches_shown), (Pos { page: 0, idx: 11 }, true));
        assert_eq!(refused(&mut e, "?nowhere\n?\n"), 2);
        assert_eq!(e.message, "pattern not found: nowhere");
    }

    #[test]
    fn motions_to_text_with_none_to_go_to_are_refused() {
        // A figure fills the screen, with the text on the page after.
        let mut e = editor_pages(&[false, true]);
        assert_eq!(refused(&mut e, "HML"), 3);
        assert_eq!(refused(&mut e, "JHH"), 0);
        // With no text at all, nor is there a line or a last glyph.
        let mut e = editor_pages(&[false]);
        assert_eq!(refused(&mut e, "0$GM"), 4);
    }

    #[test]
    fn scrolls_sideways_at_the_edge_are_refused() {
        // The width fits, as when a PDF opens.
        let mut e = editor();
        assert_eq!(refused(&mut e, "zlzhzLzH"), 4);
        keys(&mut e, ":zoom 300\n");
        assert_eq!(refused(&mut e, "zLzlzhzH"), 0);
        keys(&mut e, "zHzHzH");
        assert_eq!(refused(&mut e, "zhzl"), 1);
    }

    #[test]
    fn layouts_keep_the_cursor_where_it_is_on_screen() {
        let mut e = editor_pages(&[true, true, true]);
        keys(&mut e, "J");
        let on_screen = |e: &Editor| e.cursor_world().unwrap().center() - e.view.center;
        let (cursor, at) = (e.cursor, on_screen(&e));
        keys(&mut e, ":layout h\n");
        assert_eq!((e.cursor, e.view.layout()), (cursor, &Layout::horizontal(3)));
        assert!((on_screen(&e) - at).length() < 1e-3, "{:?} {at:?}", on_screen(&e));
        keys(&mut e, ":layout\n");
        assert_eq!(e.message, "layout: horizontal");
        keys(&mut e, ":layout 2\n");
        assert_eq!(e.view.layout(), &Layout::columns(3, 2));
        keys(&mut e, ":layout\n");
        assert_eq!(e.message, "layout: 2 columns");
        keys(&mut e, ":layout x\n");
        assert_eq!((e.view.layout(), e.message.as_str()), (&Layout::columns(3, 2), "layout: not a page: x"));
        keys(&mut e, ":layout 3 | 1-2\n:layout\n");
        assert_eq!(e.message, "layout: 3 | 1-2");
        keys(&mut e, ":layout v\n");
        assert_eq!(e.view.layout(), &Layout::vertical(3));
    }

    #[test]
    fn layouts_written_read_back_as_they_are() {
        let mut e = editor_pages(&[true; 4]);
        for spec in ["3-3", "4 | 1-3", "_ 2 | 1", "2-1 4", "v", "h", "3"] {
            keys(&mut e, &format!(":layout {spec}\n:layout\n"));
            let (layout, written) = (e.view.layout().clone(), e.message.replace("layout: ", ""));
            keys(&mut e, &format!(":layout v\n:layout {written}\n"));
            assert_eq!(e.view.layout(), &layout, "{spec} written as {written}");
        }
    }

    #[test]
    fn scrolled_sideways_the_cursor_stays_on_screen_at_any_zoom() {
        // A short line, and further down one across the page.
        let long = "x".repeat(90);
        let mut e = editor_with(&[("ab", 50.0, 100.0), (&long, 50.0, 150.0)]);
        keys(&mut e, ":zoom 300\n");
        for k in ["zL", "zL", "zl", "zH", "zh", "zH"] {
            keys(&mut e, k);
            assert!(e.view.viewport().contains(e.cursor_world().unwrap().center()), "{k}");
        }
    }

    #[test]
    fn pages_side_by_side_are_gone_to_and_scrolled_to() {
        let mut e = editor_pages(&[true, true, true]);
        keys(&mut e, ":layout h\n");
        // Motions keep to the order of pages.
        keys(&mut e, "G");
        assert_eq!(e.cursor.page, 2);
        assert!(e.view.shows(2) && !e.view.shows(0));
        keys(&mut e, "2K");
        assert!(e.view.shows(0) && !e.view.shows(2));
        // Scrolled sideways, the cursor stays on screen.
        keys(&mut e, "zLzLzL");
        assert!(!e.view.shows(0));
        assert!(e.view.viewport().contains(e.cursor_world().unwrap().center()));
        let center = e.view.center;
        keys(&mut e, "zh");
        assert_eq!(e.view.center, center - Vec2::new(36.0, 0.0));
    }

    #[test]
    fn pages_left_out_are_gone_past() {
        let mut e = editor_pages(&[true, true, true, true]);
        keys(&mut e, "J");
        // The cursor on a page left out goes to the next one laid out.
        keys(&mut e, ":layout 1 3-4\n");
        assert_eq!(e.cursor, Pos { page: 2, idx: 0 });
        assert!(!e.view.laid_out(1) && e.view.shows(2));
        keys(&mut e, "K");
        assert_eq!(e.cursor.page, 0);
        keys(&mut e, "J");
        assert_eq!(e.cursor.page, 2);
        // Text does not read on across them.
        keys(&mut e, "gg}}");
        assert_eq!(e.cursor, e.text.last_until(0).unwrap());
        keys(&mut e, "J");
        keys(&mut e, "{{");
        assert_eq!(e.cursor, Pos { page: 2, idx: 0 });
        keys(&mut e, ":2\n");
        assert_eq!(e.cursor, Pos { page: 2, idx: 0 });
        keys(&mut e, "2gg");
        assert_eq!(e.cursor, Pos { page: 2, idx: 0 });
        // Or with none after it, the one before.
        keys(&mut e, "G:layout 1-3\n");
        assert_eq!(e.cursor.page, 2);
        assert_eq!(e.cursor, e.text.last_until(2).unwrap());
        keys(&mut e, "/alpha\n");
        assert_eq!(e.cursor, Pos { page: 0, idx: 0 });
        keys(&mut e, ":layout v\n");
        assert!(e.view.laid_out(1) && e.text.is_valid(Pos { page: 1, idx: 0 }));
    }

    #[test]
    fn layouts_hiding_the_cursor_wait_for_the_text_after_it() {
        // As when :layout is typed before the text of the pages after the
        // cursor is read.
        let mut e = Editor::default();
        let page = PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        e.open(vec![page; 4], vec![], Vec::new(), Vec2::new(624.0, 400.0));
        e.set_text(0, sample_text());
        e.set_text(1, sample_text());
        keys(&mut e, "J:layout 1 | 3-\n");
        assert!(e.view.shows(2) && !e.text.is_valid(e.cursor));
        e.set_text(2, PageText::default());
        e.set_text(3, sample_text());
        assert_eq!(e.cursor, Pos { page: 3, idx: 0 });
    }

    #[test]
    fn selections_stop_short_of_hidden_pages() {
        let mut e = editor_pages(&[true, true, true, true]);
        keys(&mut e, ":layout 1 3 | 4\nvJ");
        let first = Pos { page: 0, idx: 0 };
        assert_eq!((e.cursor, e.message.as_str()), (first, "a page between is hidden"));
        keys(&mut e, "/alpha\n");
        assert_eq!(e.cursor, first);
        keys(&mut e, "G");
        assert_eq!(e.cursor, first);
        // Across pages shown one after the other, it reads on.
        let effects = keys(&mut e, "\x1bggJvJ$y");
        let Some(Effect::Yank(text)) = effects.last() else { panic!("{effects:?}") };
        assert_eq!(text, "alpha beta gamma delta epsilon alpha beta gamma");
    }

    #[test]
    fn selections_refused_leave_the_view_where_it_was() {
        let mut e = editor_pages(&[true, true, true, true]);
        keys(&mut e, ":layout 1 3 | 4\nv");
        let (first, center) = (e.cursor, e.view.center);
        keys(&mut e, "J");
        assert_eq!((e.cursor, e.view.center, e.refused), (first, center, 1));
        // Where a search began, not where it showed the match.
        keys(&mut e, "/alpha");
        assert_ne!(e.view.center, center);
        keys(&mut e, "\n");
        assert_eq!((e.cursor, e.view.center), (first, center));
        // Scrolled down to text on the page after the one hidden, it stays,
        // rather than going back to the cursor.
        for _ in 0..10 {
            let y = e.view.center.y;
            e.key(Key::Ctrl('d'));
            assert!(e.view.center.y <= y, "{y} to {}", e.view.center.y);
        }
        assert_eq!((e.cursor, e.message.as_str()), (first, "a page between is hidden"));
    }

    #[test]
    fn searches_typed_on_keep_to_a_match_after_a_hidden_page() {
        let mut e = editor_pages(&[true, true, true]);
        keys(&mut e, ":layout 1 3\n/alp");
        assert_eq!(e.preview.map(|m| m.0), Some(Pos { page: 2, idx: 0 }));
        e.key(Key::Ctrl('g'));
        e.key(Key::Ctrl('t'));
        keys(&mut e, "h");
        assert_eq!(e.preview.map(|m| m.0), Some(Pos { page: 2, idx: 0 }));
    }

    #[test]
    fn fits_the_page_of_the_cursor_or_the_layout() {
        let mut e = editor_pages(&[true, true, true]);
        keys(&mut e, ":layout h\nJzw");
        let (page, view) = (e.view.page_rect(1), e.view.viewport());
        assert!(page.min.x > view.min.x && page.max.x < view.max.x);
        keys(&mut e, "zP");
        assert!((0..3).all(|p| e.view.viewport().contains(e.view.page_rect(p).center())));
        keys(&mut e, "zp");
        let (page, view) = (e.view.page_rect(1), e.view.viewport());
        assert!(page.min.cmpgt(view.min).all() && page.max.cmplt(view.max).all());
        keys(&mut e, "zW");
        assert!(e.view.shows(0) && e.view.shows(2));
    }

    #[test]
    fn a_document_of_no_pages_takes_any_key() {
        let mut e = editor_pages(&[]);
        for k in ["zw", "zp", "zW", "zP", "zh", "zL", "J", "K", "gg", "3gg", "G", "H", "w", "v", "\x1b", "/a\n"] {
            keys(&mut e, k);
        }
        for k in [Key::Ctrl('d'), Key::Ctrl('e'), Key::Ctrl('w'), Key::Char('l')] {
            e.key(k);
        }
        for spec in ["v", "h", "2", "-", "1", ""] {
            keys(&mut e, &format!(":1\n:layout {spec}\n"));
        }
        assert_eq!(e.message, "layout: vertical");
        keys(&mut e, ":layout -\n");
        assert_eq!(e.message, "layout: no pages");
    }

    #[test]
    fn fitting_a_layout_too_large_to_fit_keeps_the_cursor_on_screen() {
        // 34 pages side by side are wider than the screen at 10%.
        let mut e = editor_pages(&[true; 34]);
        keys(&mut e, ":layout h\nzP");
        assert_eq!(e.view.zoom, crate::view::MIN_ZOOM);
        assert!(e.view.viewport().contains(e.cursor_world().unwrap().center()));
    }

    #[test]
    fn selections_go_to_the_page_counted() {
        let mut e = editor_pages(&[true, true, true]);
        keys(&mut e, "v3gg");
        assert_eq!((e.cursor, e.mode), (Pos { page: 2, idx: 0 }, Mode::Visual { line: false }));
        keys(&mut e, "2G");
        assert_eq!(e.cursor, Pos { page: 1, idx: 0 });
        // A count before a color is used up by it.
        keys(&mut e, "3\"gw");
        assert_eq!(e.cursor, Pos { page: 1, idx: 6 });
    }

    #[test]
    fn highlight_undo_redo_clear() {
        let mut e = editor();
        keys(&mut e, "\"gves");
        assert_eq!(e.annots.len(), 1);
        assert_eq!(e.annots[0].color, PALETTE[1].highlight);
        assert!(e.dirty());
        keys(&mut e, "u");
        assert!(e.annots.is_empty());
        e.key(Key::Ctrl('r'));
        assert_eq!(e.annots.len(), 1);
        // A selection spanning pages yields one highlight per page.
        keys(&mut e, "Gvggjes");
        assert_eq!(e.annots.len(), 3);
        // a and a color key highlight in that color, leaving the color
        // for new annotations as it was.
        keys(&mut e, "ggveab");
        assert_eq!(e.mode, Mode::Normal);
        assert_eq!(e.annots.len(), 4);
        assert_eq!(e.annots[3].color, PALETTE[2].highlight);
        assert_eq!(e.color, 1);
        keys(&mut e, "veax");
        assert_eq!(e.message, "no color 'x'");
        assert_eq!(e.annots.len(), 4);
        // The selection stays, as after c and no color.
        assert_eq!(e.mode, Mode::Visual { line: false });
        // Esc drops a, as it does c, and the selection stays.
        assert_eq!(refused(&mut e, "a\x1b"), 0);
        assert_eq!((e.mode, e.pending.as_str()), (Mode::Visual { line: false }, ""));
        keys(&mut e, "\x1b:clear\n");
        assert!(e.annots.is_empty());
        assert_eq!(keys(&mut e, ":w\n"), vec![Effect::Save]);
    }

    #[test]
    fn undo_goes_back_through_each_change_kept_as_what_it_changed() {
        let mut e = editor();
        let mut states = vec![Vec::new()];
        for k in ["ves", "wves", "wwves"] {
            keys(&mut e, k);
            states.push(e.annots.clone());
        }
        // Each highlight made is kept as none of the annotations, but the
        // latest.
        let kept = |e: &Editor| e.undo.older.iter().map(|(patch, _)| patch.kept().len()).collect::<Vec<_>>();
        assert_eq!(kept(&e), [0, 0]);
        // One deleted, one recolored, then all.
        for k in ["bbx", "ggcr", ":clear\n"] {
            keys(&mut e, k);
            states.push(e.annots.clone());
        }
        assert_eq!(states.iter().map(Vec::len).collect::<Vec<_>>(), [0, 1, 2, 3, 2, 2, 0]);
        assert_ne!(states[4], states[5]);
        // The delete and the recolor are each kept as the one annotation
        // they changed, as it was; what the clear emptied is kept whole,
        // as the latest.
        assert_eq!(kept(&e), [0, 0, 0, 1, 1]);
        assert_eq!(e.undo.older[3].0.kept(), [&states[3][1]]);
        assert_eq!(e.undo.older[4].0.kept(), [&states[4][0]]);
        assert_eq!(e.undo.latest.as_ref().map(|(annots, _)| annots), Some(&states[5]));
        for state in states.iter().rev().skip(1) {
            keys(&mut e, "u");
            assert_eq!(&e.annots, state);
        }
        assert_eq!(refused(&mut e, "u"), 1);
        for state in &states[1..] {
            e.key(Key::Ctrl('r'));
            assert_eq!(&e.annots, state);
        }
    }

    #[test]
    fn a_change_to_the_first_and_last_of_many_annotations_keeps_those_two() {
        // A word highlighted on the first page, then on each of 100 more,
        // then the next word on the first page, last.
        let mut e = editor_pages(&[true; 101]);
        keys(&mut e, "ves");
        for p in 2..=101 {
            keys(&mut e, &format!("{p}ggves"));
        }
        keys(&mut e, "ggwves");
        let mut states = vec![e.annots.clone()];
        // Both recolored, then both deleted, then a step after to keep the
        // delete too.
        for k in ["ggvwecr", "ggvwed", "ves"] {
            keys(&mut e, k);
            states.push(e.annots.clone());
        }
        assert_eq!(states.iter().map(Vec::len).collect::<Vec<_>>(), [102, 102, 100, 101]);
        let older = &e.undo.older[e.undo.older.len() - 2..];
        assert_eq!(older[0].0.kept(), [&states[0][0], &states[0][101]]);
        assert_eq!(older[1].0.kept(), [&states[1][0], &states[1][101]]);
        for state in states.iter().rev().skip(1) {
            keys(&mut e, "u");
            assert_eq!(&e.annots, state);
        }
    }

    #[test]
    fn a_patch_keeps_only_what_changed_and_makes_back_what_was() {
        // Lists of up to 11 of three values, so that many are the same,
        // changed by some removed, replaced or added, then anyhow.
        let mut seed = 1u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for i in 0..20_000 {
            let was: Vec<usize> = (0..next(12)).map(|_| next(3)).collect();
            let (mut now, mut changed) = (Vec::new(), 0);
            for &x in &was {
                match i % 3 {
                    0 if next(3) == 0 => changed += 1,
                    1 if next(3) == 0 => {
                        now.push((x + 1 + next(2)) % 3);
                        changed += 1;
                    }
                    2 if next(3) == 0 => now.extend([next(3), x]),
                    _ => now.push(x),
                }
            }
            if i % 3 == 2 && next(2) == 0 {
                now.push(next(3));
            }
            let patch = Patch::between(was.clone(), &now);
            assert_eq!(patch.kept().len(), changed, "{was:?} to {now:?}");
            assert_eq!(patch.undo(&now), was, "back from {now:?}");
            let now: Vec<usize> = (0..next(12)).map(|_| next(3)).collect();
            assert_eq!(Patch::between(was.clone(), &now).undo(&now), was, "back from {now:?}");
        }
    }

    #[test]
    fn selections_highlight_with_enter_and_in_lines() {
        let mut e = editor();
        // Enter, as s, in the current color.
        keys(&mut e, "\"rwve\n");
        assert_eq!((e.mode, e.annots.len()), (Mode::Normal, 1));
        assert_eq!(e.annots[0].color, PALETTE[3].highlight);
        // A selection of lines, whole, as with s, in the color after a;
        // a count before a is for no key.
        keys(&mut e, "Vs");
        let line = e.annots[1].kind.clone();
        keys(&mut e, "uV3ab");
        assert_eq!((e.mode, e.count, e.annots.len()), (Mode::Normal, None, 2));
        assert_eq!((&e.annots[1].kind, e.annots[1].color), (&line, PALETTE[2].highlight));
        assert_ne!(e.annots[1].kind, e.annots[0].kind);
    }

    #[test]
    fn notes_insert_edit_delete() {
        let mut e = editor();
        keys(&mut e, "w\"ri\nhi\x1b");
        assert_eq!(e.annots.len(), 1);
        let AnnotKind::Note { text, .. } = &e.annots[0].kind else { panic!() };
        assert_eq!(text, "hi");
        assert_eq!(e.annots[0].color, PALETTE[3].ink);
        // `i` on the same glyph edits the note.
        keys(&mut e, "i!\x1b");
        let AnnotKind::Note { text, .. } = &e.annots[0].kind else { panic!() };
        assert_eq!(text, "hi!");
        keys(&mut e, "gg]a");
        assert_eq!(e.cursor.idx, 6);
        // `a` is for highlighting only: it writes no note, and with no
        // selection, the key after it is refused rather than run.
        assert_eq!(refused(&mut e, "ab"), 1);
        assert_eq!((e.mode, e.pending.as_str(), e.cursor.idx, e.annots.len()), (Mode::Normal, "", 6, 1));
        assert_eq!(e.message, "highlight a selection (v)");
        // Esc drops it, as it does c.
        assert_eq!(refused(&mut e, "a\x1b"), 0);
        assert_eq!(e.pending, "");
        keys(&mut e, "x");
        assert!(e.annots.is_empty());
    }

    #[test]
    fn notes_left_as_they_were_leave_nothing_to_undo() {
        let mut e = editor();
        keys(&mut e, "i\nhi\x1b");
        let undo = e.undo.len();
        keys(&mut e, "i\x1bi!\u{8}\x1b");
        assert_eq!(e.undo.len(), undo);
        keys(&mut e, "u");
        assert!(e.annots.is_empty());
    }

    fn note_at(e: &Editor, i: usize) -> (Vec2, Option<Vec2>) {
        let AnnotKind::Note { at, anchor, .. } = e.annots[i].kind else { panic!() };
        (at, anchor)
    }

    fn note_rect_of(e: &Editor, i: usize) -> Rect {
        let AnnotKind::Note { at, width, text, size, .. } = &e.annots[i].kind else { panic!() };
        note_rect(*at, *width, text, *size)
    }

    #[test]
    fn notes_start_in_the_margin_nearer_their_glyph() {
        let mut e = editor();
        // "beta" is nearer the left edge of the text, at 50pt.
        keys(&mut e, "wi");
        assert_eq!(e.mode, Mode::Place);
        keys(&mut e, "\nhi\x1b");
        let r = note_rect_of(&e, 0);
        assert_eq!((r.min.x, r.max.x, r.min.y), (NOTE_EDGE, 50.0 - NOTE_GAP, 100.0 - NOTE_PADDING));
        assert_eq!(note_at(&e, 0).1, Some(Vec2::new(86.0, 110.0)));
        // The end of the line is nearer the right edge, at 146pt.
        keys(&mut e, "$i\nho\x1b");
        let r = note_rect_of(&e, 1);
        assert_eq!((r.min.x, r.max.x, r.min.y), (146.0 + NOTE_GAP, 600.0 - NOTE_EDGE, 100.0 - NOTE_PADDING));
        // Below the note already there, which it would cover.
        keys(&mut e, "ji\nho\x1b");
        assert_eq!(note_rect_of(&e, 2).min.y, r.max.y + NOTE_GAP);
        // Each is found from its glyph, and drawn with a line to it.
        keys(&mut e, "ggw]a");
        assert_eq!(e.cursor.idx, 15);
        keys(&mut e, "i!\x1b");
        let AnnotKind::Note { text, .. } = &e.annots[1].kind else { panic!() };
        assert_eq!(text, "ho!");
        let still = Drawn::still(e.view.center);
        let lines = e.shapes(still, still).into_iter().filter(|s| matches!(s, Shape::Line { .. })).count();
        assert_eq!(lines, 3);
    }

    #[test]
    fn selections_across_pages_touch_the_notes_about_their_text() {
        let mut e = editor();
        keys(&mut e, "wi\na\x1b2ggwi\nb\x1b");
        assert_eq!((e.annots[0].page, e.annots[1].page), (0, 1));
        keys(&mut e, "ggvGd");
        assert_eq!(e.message, "deleted 2 annotations");
    }

    #[test]
    fn notes_wrap_in_their_box_and_grow_down() {
        let mut e = editor();
        keys(&mut e, "wi\nthe margin is narrow, so this wraps\x1b");
        let r = note_rect_of(&e, 0);
        assert_eq!(r.max.x, 50.0 - NOTE_GAP);
        assert!(r.height() > 3.0 * CELL.y);
        let t = e.text.page(0).unwrap();
        assert!(!t.glyphs.iter().any(|g| r.contains(g.quad.center())));
    }

    #[test]
    fn notes_being_written_wrap_as_they_will_be_written() {
        let mut e = editor();
        // Six letters fill a line of a note in the margin, 40pt wide.
        keys(&mut e, "wi\nabc de");
        let still = Drawn::still(e.view.center);
        let shapes = e.shapes(still, still);
        let text = shapes.iter().find_map(|s| if let Shape::Text { text, .. } = s { Some(text.clone()) } else { None });
        let background = shapes.iter().find_map(|s| if let Shape::Rect { rect, color: NOTE_BACKGROUND, .. } = s { Some(*rect) } else { None });
        // With the text cursor after the text, rather than it, and the
        // word before it, on a line of their own.
        assert_eq!(text.as_deref(), Some("abc de|"));
        keys(&mut e, "\x1b");
        assert_eq!(background, Some(note_rect_of(&e, 0)));
    }

    #[test]
    fn notes_move_on_a_grid_and_take_an_area_marked() {
        let mut e = editor();
        keys(&mut e, "$i");
        let start = e.placing.unwrap().at;
        keys(&mut e, "3jhH");
        assert!((e.placing.unwrap().at - start - Vec2::new(-9.0 * CELL.x, 3.0 * CELL.y)).length() < 1e-3);
        // Not off the page.
        keys(&mut e, "100l");
        let p = e.placing.unwrap();
        assert_eq!(p.rect().max.x, 600.0 - NOTE_EDGE);
        keys(&mut e, "0gg");
        assert_eq!(e.placing.unwrap().at, Vec2::splat(NOTE_EDGE));
        // An area of 5 cells by 3, from either corner.
        keys(&mut e, "4l2jv4h2k");
        assert_eq!(e.status().0, "-- PLACE AREA -- (v keeps it, Enter writes)");
        let near = |a: Vec2, b: Vec2| (a - b).length() < 1e-3;
        let marked = e.placing.unwrap().rect();
        assert!(near(marked.min, Vec2::splat(NOTE_EDGE)));
        assert!(near(marked.size(), CELL * Vec2::new(5.0, 3.0)));
        keys(&mut e, "o");
        assert_eq!(e.placing.unwrap().rect(), marked);
        // Kept, and moved as a box.
        keys(&mut e, "vl");
        assert!(near(e.placing.unwrap().rect().size(), marked.size()));
        keys(&mut e, "\nhi\x1b");
        assert!(near(note_rect_of(&e, 0).min, marked.min + Vec2::X * CELL));
        assert!((note_rect_of(&e, 0).width() - marked.width()).abs() < 1e-3);
        // Esc places nothing.
        keys(&mut e, "Gi\x1b");
        assert_eq!((e.mode, e.annots.len()), (Mode::Normal, 1));
        assert_eq!(refused(&mut e, "io"), 1);
        assert_eq!(e.mode, Mode::Place);
    }

    #[test]
    fn esc_drops_a_command_begun_while_placing_a_note_but_not_the_note() {
        let mut e = editor();
        keys(&mut e, "i");
        for begun in ["g\x1b", "3g\x1b"] {
            assert_eq!(refused(&mut e, begun), 0);
            assert_eq!((e.mode, e.pending.as_str(), e.count), (Mode::Place, "", None));
        }
        e.key(Key::Char('g'));
        e.key(Key::Ctrl('c'));
        assert_eq!((e.mode, e.pending.as_str()), (Mode::Place, ""));
        keys(&mut e, "\x1b");
        assert_eq!(e.mode, Mode::Normal);
    }

    #[test]
    fn notes_being_written_stay_on_screen() {
        let mut e = editor();
        // The line typed on, at the bottom of the note.
        let typed_shown = |e: &Editor| {
            let (page, at, width, _) = e.insert.unwrap();
            let r = e.view.rect_to_world(page, note_rect(at, width, &e.line, NOTE_SIZE));
            e.view.viewport().contains(r.min)
        };
        // Down past the bottom of the screen as it grows.
        keys(&mut e, "i3J\n");
        for c in "a note that grows down past the bottom of the screen ".repeat(4).chars() {
            keys(&mut e, &c.to_string());
            assert!(typed_shown(&e), "{:?}", e.line);
        }
        e.paste(&"and pasted ".repeat(10));
        assert!(typed_shown(&e));
        // Far from its glyph, edited from there.
        keys(&mut e, "\x1bggwiG\nfar\x1bggw");
        let r = e.view.rect_to_world(0, note_rect_of(&e, 1));
        assert!(!e.view.viewport().contains(r.center()));
        keys(&mut e, "i");
        assert_eq!(e.editing, Some(1));
        assert!(typed_shown(&e));
    }

    #[test]
    fn notes_stay_on_screen_as_they_grow_with_what_is_composed() {
        let mut e = editor();
        // At the bottom of the screen, down past it as it grows.
        keys(&mut e, "i3J\n");
        e.compose(&"にほんごのぶんしょう".repeat(8));
        let (page, rect, _) = e.composing().unwrap();
        let (r, view) = (e.view.rect_to_world(page, rect), e.view.viewport());
        assert!(view.contains(r.min), "{r:?} off {view:?}");
    }

    #[test]
    fn the_corner_of_an_area_marked_stays_on_screen() {
        let mut e = editor();
        e.view.set_zoom(2.0);
        keys(&mut e, "iv");
        // Down past the bottom of the screen, and back up past its top.
        for k in "JJJJJJKKKKKK".chars() {
            e.key(Key::Char(k));
            let p = e.placing.unwrap();
            let cell = e.view.rect_to_world(0, Rect { min: p.at, max: p.at + CELL });
            let shown = |v: Vec2| e.view.viewport().contains(v);
            assert!(shown(cell.min) && shown(cell.max), "{k}: {cell:?} off {:?}", e.view.viewport());
        }
    }

    #[test]
    fn sideways_text_leaves_the_margin_free() {
        let mut e = editor_with(&[("alpha beta", 100.0, 100.0)]);
        // A line read upwards down the left edge, as arXiv stamps papers.
        let mut t = e.text.page(0).unwrap().clone();
        let v = |x, y| Vec2::new(x, y);
        t.push_line(1, (0..5).map(|i| {
            let y = 300.0 - i as f32 * 6.0;
            Glyph { c: 'x', quad: Quad { ul: v(20.0, y), ur: v(20.0, y - 6.0), ll: v(30.0, y), lr: v(30.0, y - 6.0) } }
        }));
        e.set_text(0, t);
        keys(&mut e, "i\nhi\x1b");
        assert_eq!(note_rect_of(&e, 0).max.x, 100.0 - NOTE_GAP);
    }

    #[test]
    fn notes_about_text_all_set_sideways_start_in_a_margin() {
        // A table turned to fit its page, all of its text read upwards.
        let mut e = editor_with(&[]);
        let v = |x, y| Vec2::new(x, y);
        let mut t = PageText::default();
        t.push_line(0, (0..5).map(|i| {
            let y = 300.0 - i as f32 * 6.0;
            Glyph { c: 'x', quad: Quad { ul: v(200.0, y), ur: v(200.0, y - 6.0), ll: v(210.0, y), lr: v(210.0, y - 6.0) } }
        }));
        e.set_text(0, t);
        keys(&mut e, "i");
        let r = e.placing.unwrap().rect();
        assert_eq!((r.min.x, r.max.x), (210.0 + NOTE_GAP, 600.0 - NOTE_EDGE));
    }

    #[test]
    fn notes_start_on_the_page_past_notes_down_to_its_bottom() {
        let mut e = editor();
        let at = Vec2::new(200.0, 90.0);
        let kind = AnnotKind::Note { at, width: 100.0, text: "x\n".repeat(70), size: NOTE_SIZE, anchor: None };
        e.annots = vec![Annot { page: 0, color: [0.0; 3], kind }];
        keys(&mut e, "$i");
        assert_eq!(e.placing.unwrap().rect().max.y, 800.0 - NOTE_EDGE);
        // As below a glyph on the last line.
        let mut e = editor_with(&[(&"x".repeat(97), 10.0, 785.0)]);
        keys(&mut e, "i");
        assert_eq!(e.placing.unwrap().rect().max.y, 800.0 - NOTE_EDGE);
    }

    #[test]
    fn notes_start_below_their_glyph_when_the_margins_are_narrow() {
        let mut e = editor_with(&[(&"x".repeat(97), 10.0, 100.0)]);
        keys(&mut e, "i\nhi\x1b");
        assert_eq!(note_at(&e, 0), (Vec2::new(10.0, 111.0), Some(Vec2::new(10.0, 110.0))));
        assert_eq!(note_rect_of(&e, 0).width(), BELOW_CELLS * CELL.x);
    }

    #[test]
    fn notes_without_an_anchor_stay_where_they_are() {
        let mut e = editor();
        let at = Vec2::new(50.0, 111.0);
        let kind = AnnotKind::Note { at, width: 20.0, text: "hi".into(), size: NOTE_SIZE, anchor: None };
        e.annots = vec![Annot { page: 0, color: [0.0; 3], kind }];
        keys(&mut e, "i!\x1b");
        let AnnotKind::Note { text, .. } = &e.annots[0].kind else { panic!() };
        assert_eq!((text.as_str(), note_at(&e, 0)), ("hi!", (at, None)));
    }

    #[test]
    fn recolor_at_cursor_and_in_selection() {
        let mut e = editor();
        keys(&mut e, "ves\"ri\nhi\x1b");
        assert_eq!(e.color, 3);
        // The note at the cursor, not the highlight under it, and the
        // color for new annotations stays.
        keys(&mut e, "cb");
        assert_eq!(e.annots[1].color, PALETTE[2].ink);
        assert_eq!(e.annots[0].color, PALETTE[0].highlight);
        assert_eq!(e.color, 3);
        // Past the note, the highlight.
        keys(&mut e, "ecg");
        assert_eq!(e.annots[0].color, PALETTE[1].highlight);
        assert_eq!(e.annots[1].color, PALETTE[2].ink);
        keys(&mut e, "u");
        assert_eq!(e.annots[0].color, PALETTE[0].highlight);
        // A selection recolors every annotation it touches.
        keys(&mut e, "ggvjco");
        assert_eq!(e.mode, Mode::Normal);
        assert_eq!(e.annots[0].color, PALETTE[5].highlight);
        assert_eq!(e.annots[1].color, PALETTE[5].ink);
        assert_eq!(e.message, "2 annotations orange");
        // Nothing to undo when nothing changed, which is no error.
        let undo = e.undo.len();
        assert_eq!(refused(&mut e, "ggvjco"), 0);
        assert_eq!(e.undo.len(), undo);
        // The whole line, from the end of it, where neither is.
        keys(&mut e, "gg$Vcp");
        assert_eq!(e.mode, Mode::Normal);
        assert_eq!(e.annots[0].color, PALETTE[4].highlight);
        assert_eq!(e.annots[1].color, PALETTE[4].ink);
        keys(&mut e, "Gcg");
        assert_eq!(e.message, "no annotation here");
        keys(&mut e, "ggcq");
        assert_eq!(e.message, "no color 'q'");
    }

    #[test]
    fn notes_being_edited_show_in_their_own_color() {
        let mut e = editor();
        keys(&mut e, "i\nhi\x1bcb\"ri");
        let still = Drawn::still(e.view.center);
        let colors: Vec<_> = e
            .shapes(still, still)
            .into_iter()
            .filter_map(|s| if let Shape::Text { color, .. } = s { Some(color) } else { None })
            .collect();
        assert_eq!(colors, [PALETTE[2].ink]);
        keys(&mut e, "!\x1b");
        assert_eq!(e.annots[0].color, PALETTE[2].ink);
    }

    #[test]
    fn notes_are_drawn_whole_the_one_written_on_top() {
        let mut e = editor();
        let note = |y: f32, text: &str| {
            let kind = AnnotKind::Note { at: Vec2::new(300.0, y), width: 60.0, text: text.into(), size: NOTE_SIZE, anchor: None };
            Annot { page: 0, color: [0.0; 3], kind }
        };
        // The second over the first, which reaches down under it.
        e.annots = vec![note(200.0, "a\nb\nc"), note(210.0, "d")];
        keys(&mut e, "i\nx");
        // Their backgrounds and text, in the order the app draws them.
        let still = Drawn::still(e.view.center);
        let mut shapes = e.shapes(still, still);
        shapes.sort_by(|a, b| a.z().total_cmp(&b.z()));
        let drawn: Vec<&str> = (shapes.iter())
            .filter_map(|s| match s {
                Shape::Rect { color: NOTE_BACKGROUND, .. } => Some("background"),
                Shape::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(drawn, ["background", "a\nb\nc", "background", "d", "background", "x|"]);
    }

    #[test]
    fn search_and_yank() {
        let mut e = editor();
        keys(&mut e, "/epsilon\n");
        assert_eq!(e.cursor, Pos { page: 0, idx: 22 });
        keys(&mut e, "n");
        assert_eq!(e.cursor, Pos { page: 1, idx: 22 });
        let fx = keys(&mut e, "ggvjy");
        assert_eq!(fx, vec![Effect::Yank("alpha beta gamma d".into())]);
    }

    /// The page of each outline drawn, in page order.
    fn outlined(e: &Editor) -> Vec<usize> {
        outlined_from(e, e.view.center)
    }

    /// The page of each outline drawn from world position `center`, in
    /// page order.
    fn outlined_from(e: &Editor, center: Vec2) -> Vec<usize> {
        outlined_between(e, center, center)
    }

    /// The page of each outline drawn from world position `center`, blurred
    /// back to `trail`, in page order.
    fn outlined_between(e: &Editor, center: Vec2, trail: Vec2) -> Vec<usize> {
        let mut pages: Vec<usize> = e
            .shapes(Drawn::still(center), Drawn::still(trail))
            .iter()
            .filter_map(|s| if let Shape::Outline { page, .. } = s { Some(*page) } else { None })
            .collect();
        pages.sort_unstable();
        pages
    }

    /// The page of each quad filled as the current match.
    fn current_match(e: &Editor) -> Vec<usize> {
        let filled = |s: &Shape| match s {
            Shape::Quad { page, color, .. } if *color == CURRENT_MATCH_FILL => Some(*page),
            _ => None,
        };
        let still = Drawn::still(e.view.center);
        e.shapes(still, still).iter().filter_map(filled).collect()
    }

    #[test]
    fn matches_on_screen_are_outlined() {
        let mut e = editor();
        assert!(outlined(&e).is_empty());
        // Page 1 is below the screen.
        keys(&mut e, "/a\n");
        assert_eq!(outlined(&e), [0; 6]);
        // Until another search is typed after / or ?.
        keys(&mut e, "/");
        assert_eq!(outlined(&e), [0; 6]);
        keys(&mut e, "\x1b:noh\n");
        assert!(outlined(&e).is_empty());
        // Until the next search, as in Vim.
        keys(&mut e, "N");
        assert_eq!(outlined(&e), [0; 6]);
        keys(&mut e, "J");
        assert_eq!(outlined(&e), [1; 6]);
        // One outline for each line a match is on.
        keys(&mut e, "/gamma delta\n");
        assert_eq!(outlined(&e), [1; 2]);
        e.key(Key::Ctrl('l'));
        assert!(outlined(&e).is_empty());
        // n wraps around to the match on page 0.
        keys(&mut e, "n");
        assert_eq!(outlined(&e), [0; 2]);
        // Every page on screen, not only the cursor's.
        keys(&mut e, ":zoom 25\n");
        assert_eq!(outlined(&e), [0, 0, 1, 1]);
    }

    #[test]
    fn matches_are_outlined_on_the_pages_drawn() {
        let mut e = editor();
        keys(&mut e, "/a\n");
        let top = e.view.center;
        keys(&mut e, "J");
        assert_eq!(outlined(&e), [1; 6]);
        // Page 0 is still drawn while the view glides down to page 1.
        assert_eq!(outlined_from(&e, top), [0; 6]);
    }

    #[test]
    fn matches_are_outlined_on_the_pages_blurred_over() {
        let mut e = editor_pages(&[true; 3]);
        keys(&mut e, "/a\n");
        let top = e.view.center;
        e.view.place(e.view.page_top(2), 0.0);
        assert_eq!(outlined(&e), [2; 6]);
        // Blurred back to page 0, over page 1 on the way.
        let pages = outlined_between(&e, e.view.center, top);
        assert_eq!(pages, [[0; 6], [1; 6], [2; 6]].concat());
    }

    #[test]
    fn annotations_are_drawn_only_where_shown() {
        let mut e = editor_pages(&[true; 3]);
        let v = |x, y| Vec2::new(x, y);
        let quad = Quad { ul: v(50.0, 100.0), ur: v(90.0, 100.0), ll: v(50.0, 110.0), lr: v(90.0, 110.0) };
        let highlight = |page| Annot { page, color: [1.0, 0.9, 0.2], kind: AnnotKind::Highlight { quads: vec![quad] } };
        let note = |page, y| {
            let kind = AnnotKind::Note { at: v(50.0, y), width: 20.0, text: "a\nb\nc\nd\ne".into(), size: NOTE_SIZE, anchor: None };
            Annot { page, color: [0.0; 3], kind }
        };
        // The note on page 0 reaches past its bottom into page 1.
        e.annots = vec![highlight(0), highlight(1), highlight(2), note(0, 780.0), note(2, 100.0)];
        e.view.place(e.view.page_top(1), 0.0);
        let still = Drawn::still(e.view.center);
        let drawn = e.shapes(still, still).into_iter().filter_map(|s| match s {
            Shape::Highlight { page, .. } => Some(('h', page)),
            Shape::Text { page, .. } => Some(('n', page)),
            _ => None,
        });
        assert_eq!(drawn.collect::<Vec<_>>(), [('h', 1), ('n', 0)]);
    }

    #[test]
    fn the_match_at_the_cursor_stands_out() {
        let mut e = editor();
        keys(&mut e, "/gamma delta\n");
        assert_eq!(current_match(&e), [0; 2]);
        // On any glyph of it, on either line.
        keys(&mut e, "e");
        assert_eq!(current_match(&e), [0; 2]);
        keys(&mut e, "w");
        assert_eq!(current_match(&e), [0; 2]);
        keys(&mut e, "e");
        assert_eq!(current_match(&e), [0; 2]);
        // Off it, it is outlined as the others.
        keys(&mut e, "w");
        assert!(current_match(&e).is_empty());
        assert_eq!(outlined(&e), [0; 2]);
    }

    #[test]
    fn searches_go_only_to_the_matches_shown() {
        // Not to the second ".." of "...", which is not outlined, as in Vim.
        let mut e = editor_with(&[("a ... aaaa", 50.0, 100.0)]);
        // The cursor and whether the current match is filled from it.
        let current = |e: &Editor| {
            let still = Drawn::still(e.view.center);
            let filled = e.shapes(still, still).iter().find_map(|s| match s {
                Shape::Quad { quad, color, .. } if *color == CURRENT_MATCH_FILL => Some(quad.ul),
                _ => None,
            });
            (e.cursor.idx, filled.is_some() && filled == e.text.glyph(e.cursor).map(|g| g.quad.ul))
        };
        keys(&mut e, "/..\n");
        assert_eq!(current(&e), (2, true));
        keys(&mut e, "n");
        assert_eq!(current(&e), (2, true));
        keys(&mut e, "/aa\nn");
        assert_eq!(current(&e), (8, true));
        // So with ^G while typing.
        keys(&mut e, "0/aa");
        e.key(Key::Ctrl('g'));
        assert_eq!(e.preview.map(|(a, _)| a.idx), Some(8));
    }

    #[test]
    fn searches_show_their_match_as_they_are_typed() {
        let mut e = editor();
        let (cursor, center) = (e.cursor, e.view.center);
        // From the cursor on the first "alpha", the next is on page 1,
        // below the screen.
        keys(&mut e, "/alph");
        assert_eq!((e.cursor, current_match(&e)), (cursor, vec![1]));
        assert_ne!(e.view.center, center);
        // The view goes back without a match, as without a search.
        keys(&mut e, "x");
        assert_eq!((e.view.center, outlined(&e)), (center, vec![]));
        e.key(Key::Backspace);
        assert_eq!(current_match(&e), [1]);
        for _ in 0..4 {
            e.key(Key::Backspace);
        }
        assert_eq!((e.mode, e.view.center), (Mode::Search { forward: true }, center));
        // And when the search is not taken, with nothing shown as before.
        keys(&mut e, "alph\x1b");
        assert_eq!((e.cursor, e.view.center, outlined(&e)), (cursor, center, vec![]));
        // Enter goes to the match shown.
        keys(&mut e, "/alph\n");
        assert_eq!(e.cursor, Pos { page: 1, idx: 0 });
        // A search left fills the match at the cursor again, not the one
        // typed.
        keys(&mut e, "?gamma\x1b");
        assert_eq!(current_match(&e), [1]);
    }

    #[test]
    fn the_cursor_goes_to_the_text_on_screen_once_read() {
        // As when the view is scrolled down from a first page with no text
        // before the text after it is read.
        for (text, at) in [(true, Pos { page: 2, idx: 0 }), (false, Pos { page: 1, idx: 28 })] {
            let mut e = Editor::default();
            let page = PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
            e.open(vec![page; 3], vec![], Vec::new(), Vec2::new(624.0, 400.0));
            e.view.place(e.view.page_top(2), 0.0);
            e.set_text(0, PageText::default());
            e.set_text(1, sample_text());
            assert!(!e.text.is_valid(e.cursor));
            // Or with none there, to the text before it.
            e.set_text(2, if text { sample_text() } else { PageText::default() });
            assert_eq!(e.cursor, at);
        }
    }

    #[test]
    fn searches_typed_take_the_text_read_meanwhile() {
        let mut e = editor_pages(&[true, false, true]);
        keys(&mut e, "/alph");
        assert_eq!(current_match(&e), [2]);
        // As when the text of page 1 is read after the search is typed,
        // soon after the document opens.
        e.set_text(1, sample_text());
        assert_eq!(current_match(&e), [1]);
        keys(&mut e, "\n");
        assert_eq!(e.cursor, Pos { page: 1, idx: 0 });
    }

    #[test]
    fn ctrl_g_and_ctrl_t_move_the_match_shown() {
        let mut e = editor();
        let shown = |e: &Editor| e.preview.map(|(a, _)| (a.page, a.idx));
        // The a's of "alpha beta gamma" after the cursor are at 4, 9, 12 and 15.
        keys(&mut e, "/a");
        assert_eq!(shown(&e), Some((0, 4)));
        e.key(Key::Ctrl('g'));
        e.key(Key::Ctrl('g'));
        assert_eq!(shown(&e), Some((0, 12)));
        // Typing on searches from there, not from the cursor.
        keys(&mut e, " ");
        assert_eq!(shown(&e), Some((0, 15)));
        e.key(Key::Ctrl('t'));
        assert_eq!(shown(&e), Some((0, 9)));
        // Enter goes to the match shown.
        keys(&mut e, "\n");
        assert_eq!(e.cursor, Pos { page: 0, idx: 9 });
        // So with ?, from the end of "delta".
        keys(&mut e, "/delta\ne?a");
        assert_eq!(shown(&e), Some((0, 15)));
        e.key(Key::Ctrl('t'));
        keys(&mut e, " ");
        assert_eq!(shown(&e), Some((0, 9)));
        // And from a match at the start of the document.
        keys(&mut e, "\x1bgg/alpha");
        assert_eq!(shown(&e), Some((1, 0)));
        e.key(Key::Ctrl('g'));
        // The view follows it, back from page 1.
        let at = e.glyph_world(Pos { page: 0, idx: 0 }).unwrap().center();
        assert!(e.view.viewport().contains(at));
        keys(&mut e, " ");
        assert_eq!(shown(&e), Some((0, 0)));
        // So with ?, from a match at the end of the document: typing on
        // loses it, and erasing what was typed finds it again.
        keys(&mut e, "\x1bG?n");
        e.key(Key::Ctrl('t'));
        assert_eq!(shown(&e), Some((1, 28)));
        keys(&mut e, "x");
        e.key(Key::Backspace);
        assert_eq!(shown(&e), Some((1, 28)));
    }

    #[test]
    fn views_put_back_after_a_resize_stay_on_the_document() {
        let mut e = editor();
        keys(&mut e, "/alph");
        // The window grows taller as the search is typed; the app keeps
        // the view on the document by scrolling it by nothing.
        e.view.size = Vec2::new(624.0, 800.0);
        e.view.scroll(Vec2::ZERO);
        // Back where it was without a match, and when the search is left,
        // but still on the document, which scrolling by nothing keeps it on.
        for k in [Key::Char('x'), Key::Esc] {
            e.key(k);
            let center = e.view.center;
            e.view.scroll(Vec2::ZERO);
            assert_eq!(e.view.center, center, "{k:?}");
        }
    }

    #[test]
    fn a_search_erased_starts_again_from_the_cursor() {
        let mut e = editor();
        keys(&mut e, "/a");
        e.key(Key::Ctrl('g'));
        e.key(Key::Ctrl('g'));
        assert_eq!(e.preview.map(|(a, _)| a), Some(Pos { page: 0, idx: 12 }));
        // As in Vim, the next one typed searches from the cursor, not from
        // the match ^G moved to.
        e.key(Key::Backspace);
        keys(&mut e, "a\n");
        assert_eq!(e.cursor, Pos { page: 0, idx: 4 });
    }

    #[test]
    fn noh_takes_abbreviations() {
        let mut e = editor();
        for cmd in ["noh", "nohl", "nohls", "nohlsearch"] {
            keys(&mut e, &format!("/a\n:{cmd}\n"));
            assert!(outlined(&e).is_empty(), "{cmd}");
        }
        // In Vim, :no is :noremap.
        keys(&mut e, "/a\n:no\n");
        assert!(e.message.starts_with("not a command"), "{:?}", e.message);
    }

    #[test]
    fn changes_made_while_writing_stay_unsaved() {
        let mut e = editor();
        keys(&mut e, "ves");
        assert_eq!(keys(&mut e, "ZZ"), vec![Effect::Save]);
        let written = e.annots.clone();
        keys(&mut e, "w\"ri\nhi\x1b");
        assert!(e.saved(Ok((written, Vec::new()))).is_empty());
        assert!(e.dirty());
        assert!(keys(&mut e, ":q\n").is_empty());
        assert_eq!(keys(&mut e, ":wq\n"), vec![Effect::Save]);
        assert_eq!(e.saved(Ok((e.annots.clone(), e.canvas.clone()))), vec![Effect::Quit]);
        assert!(!e.dirty());
    }

    #[test]
    fn write_and_quit_skips_writing_when_unchanged() {
        let mut e = editor();
        for cmd in ["ZZ", ":x\n", ":wq\n"] {
            assert_eq!(keys(&mut e, cmd), vec![Effect::Quit], "{cmd:?}");
        }
    }

    #[test]
    fn window_close_guards_unsaved_changes() {
        let mut e = editor();
        assert!(e.may_close());
        keys(&mut e, "ves");
        assert!(!e.may_close());
        assert!(e.status().0.starts_with("unsaved annotations"));
    }

    #[test]
    fn annotation_jumps_land_on_the_annotation() {
        let mut e = editor_with(&[("alpha beta gamma", 50.0, 100.0), ("delta epsilon", 50.0, 112.0)]);
        // Highlight "beta", "gamma" and "delta", which starts a line.
        keys(&mut e, "wveswvesj0ves");
        assert_eq!(e.annots.len(), 3);
        keys(&mut e, "gg]a");
        assert_eq!(e.cursor.idx, 6);
        keys(&mut e, "]a");
        assert_eq!(e.cursor.idx, 11);
        keys(&mut e, "]a");
        assert_eq!(e.cursor.idx, 16);
        keys(&mut e, "[a");
        assert_eq!(e.cursor.idx, 11);
        keys(&mut e, "[a[a");
        assert_eq!(e.cursor.idx, 16);
        keys(&mut e, "x");
        assert_eq!(e.annots.len(), 2);
    }

    #[test]
    fn annotation_jumps_follow_reading_order() {
        let mut e = editor_with(&[("left top", 50.0, 100.0), ("left lower", 50.0, 500.0), ("right top", 300.0, 100.0)]);
        keys(&mut e, "/right\nves/lower\nves");
        keys(&mut e, "gg]a");
        assert_eq!(e.cursor.idx, 13);
        keys(&mut e, "]a");
        assert_eq!(e.cursor.idx, 18);
    }

    #[test]
    fn scrolling_passes_pages_without_text() {
        let mut e = editor_pages(&[true, false, true]);
        for _ in 0..20 {
            e.key(Key::Ctrl('f'));
        }
        assert_eq!(e.view.current_page(), 2);
        assert_eq!(e.cursor.page, 2);
        for _ in 0..20 {
            e.key(Key::Ctrl('u'));
        }
        assert_eq!(e.view.current_page(), 0);
        assert_eq!(e.cursor.page, 0);
    }

    #[test]
    fn selections_scroll_by_lines() {
        let mut e = editor();
        keys(&mut e, "vw");
        let (anchor, center) = (e.anchor, e.view.center);
        e.key(Key::Ctrl('e'));
        assert!(e.view.center.y < center.y);
        e.key(Key::Ctrl('y'));
        assert_eq!(e.view.center, center);
        assert_eq!((e.mode, e.anchor), (Mode::Visual { line: false }, anchor));
    }

    #[test]
    fn selections_zoom_and_place_the_view() {
        let mut e = editor();
        keys(&mut e, "vw");
        let (anchor, zoom) = (e.anchor, e.view.zoom);
        keys(&mut e, "+");
        assert!(e.view.zoom > zoom);
        keys(&mut e, "-zw");
        let center = e.view.center;
        keys(&mut e, "zt");
        assert_ne!(e.view.center, center);
        e.key(Key::Ctrl('g'));
        assert_eq!(e.message, "2 pages, 0 annotations");
        assert_eq!((e.mode, e.anchor), (Mode::Visual { line: false }, anchor));
    }

    #[test]
    fn selections_extend_to_annotations() {
        let mut e = editor();
        keys(&mut e, "wwves");
        keys(&mut e, "ggv]a");
        assert_eq!((e.mode, e.anchor, e.cursor.idx), (Mode::Visual { line: false }, Pos { page: 0, idx: 0 }, 11));
    }

    #[test]
    fn a_count_ends_with_a_search_never_made() {
        for start in ["", "v"] {
            let mut e = editor();
            keys(&mut e, start);
            keys(&mut e, "3n");
            assert_eq!(e.message, "no previous search", "{start:?}");
            keys(&mut e, "w");
            assert_eq!(e.cursor, Pos { page: 0, idx: 6 }, "{start:?}");
        }
    }

    #[test]
    fn digits_end_a_prefix() {
        // As in Vim, g2 is no command, so gg then goes to the first page.
        for start in ["G", "Gv"] {
            let mut e = editor_pages(&[true, true, true]);
            keys(&mut e, start);
            let mode = e.mode;
            keys(&mut e, "g2gg");
            assert_eq!((e.cursor, e.mode, e.pending.as_str()), (Pos { page: 0, idx: 0 }, mode, ""), "{start}");
        }
    }

    #[test]
    fn selections_clear_messages_on_the_next_key() {
        let mut e = editor();
        keys(&mut e, "v");
        e.key(Key::Ctrl('g'));
        assert_eq!(e.status().0, "2 pages, 0 annotations");
        // Like in normal mode, the next key clears it.
        keys(&mut e, "w");
        assert_eq!(e.status().0, "-- VISUAL --");
        keys(&mut e, "]a");
        assert_eq!(e.status().0, "no annotations");
        keys(&mut e, "w");
        assert_eq!(e.status().0, "-- VISUAL --");
    }

    #[test]
    fn selections_extend_to_searches() {
        let mut e = editor();
        // The left and right edges of each quad drawn as selected.
        let selected = |e: &Editor| {
            let still = Drawn::still(e.view.center);
            let edges = |s: &Shape| match s {
                Shape::Quad { quad, color, .. } if *color == SELECTION => Some((quad.ul.x, quad.ur.x)),
                _ => None,
            };
            e.shapes(still, still).iter().filter_map(edges).collect::<Vec<_>>()
        };
        keys(&mut e, "v/gam");
        // Still shown while the search is typed: the "a" of "alpha".
        assert_eq!(selected(&e), [(50.0, 56.0)]);
        assert_eq!(keys(&mut e, "\ny"), vec![Effect::Yank("alpha beta g".into())]);
        keys(&mut e, "$v?be\n");
        assert_eq!(e.mode, Mode::Visual { line: false });
        assert_eq!(keys(&mut e, "y"), vec![Effect::Yank("beta gamma".into())]);
        // Cancelled, the search leaves the selection as it was.
        keys(&mut e, "ggvw/delta\x1b");
        assert_eq!((e.mode, e.cursor.idx), (Mode::Visual { line: false }, 6));
        // Of lines, the whole of "alpha beta gamma", not only "alpha b".
        keys(&mut e, "V/delta");
        assert_eq!(selected(&e), [(50.0, 146.0)]);
        keys(&mut e, "\x1b\x1b/beta\n");
        assert_eq!(e.mode, Mode::Normal);
    }

    #[test]
    fn screen_lines_do_not_scroll() {
        let mut e = editor();
        e.view.set_zoom(4.0);
        keys(&mut e, "gg");
        let center = e.view.center;
        for k in ["H", "L", "M", "H"] {
            keys(&mut e, k);
            assert_eq!(e.view.center, center, "{k}");
        }
    }

    #[test]
    fn jumps_forget_the_column() {
        let mut e = editor();
        keys(&mut e, "$jkggj");
        assert_eq!(e.cursor, Pos { page: 0, idx: 16 });
        keys(&mut e, "gg/gamma\nj");
        assert_eq!(e.cursor, Pos { page: 0, idx: 27 });
    }

    #[test]
    fn pastes_into_notes_and_the_command_line() {
        let mut e = editor();
        // Not into normal mode, where the text would run as keys.
        e.paste("dd");
        assert!(e.message.starts_with("paste into"));
        keys(&mut e, "i\n");
        e.paste("one\ttwo\nthree\u{7}");
        keys(&mut e, "\x1b");
        let AnnotKind::Note { text, .. } = &e.annots[0].kind else { panic!() };
        assert_eq!(text, "one two\nthree");
        keys(&mut e, ":");
        e.paste("2\n");
        keys(&mut e, "\n");
        assert_eq!(e.cursor.page, 1);
    }

    #[test]
    fn pastes_while_placing_a_note_wait_for_it_to_be_written() {
        let mut e = editor();
        keys(&mut e, "i");
        e.paste("x");
        assert_eq!((e.mode, e.message.as_str()), (Mode::Place, PLACE_PASTE_HINT));
        keys(&mut e, "h");
        assert!(e.key(Key::Ctrl('v')).is_empty());
        assert_eq!(e.message, PLACE_PASTE_HINT);
        // The hint names Enter, which then takes the paste.
        keys(&mut e, "\n");
        assert_eq!(e.key(Key::Ctrl('v')), [Effect::Paste]);
    }

    #[test]
    fn a_refused_paste_ends_the_command_begun() {
        let mut e = editor();
        // The hint names i, which must then start a note.
        for prefix in ["d", "\""] {
            keys(&mut e, prefix);
            e.paste("x");
            keys(&mut e, "i");
            assert_eq!(e.mode, Mode::Place, "{prefix:?}");
            keys(&mut e, "\x1b");
        }
    }

    #[test]
    fn pastes_never_run_as_keys() {
        let mut e = editor();
        // As keys, x would delete the highlight under the selection.
        keys(&mut e, "vesve");
        e.paste("xa");
        assert_eq!((e.mode, e.annots.len()), (Mode::Visual { line: false }, 1));
        // As keys, :q would close the overview; its command line takes text.
        keys(&mut e, "\x1b:help\n");
        e.paste(":q\n");
        assert_eq!(e.mode, Mode::Help);
        keys(&mut e, ":");
        e.paste("2");
        keys(&mut e, "\n");
        assert_eq!((e.mode, e.cursor.page), (Mode::Normal, 1));
        // A search runs on Enter only, with line breaks as spaces.
        keys(&mut e, "gg/");
        e.paste("gamma\ndelta\n");
        assert_eq!(e.mode, Mode::Search { forward: true });
        keys(&mut e, "\n");
        assert_eq!(e.cursor, Pos { page: 0, idx: 11 });
    }

    #[test]
    fn the_command_line_shows_what_is_composed_until_it_comes() {
        let mut e = editor();
        // Only for the command line.
        e.compose("に");
        assert_eq!(e.line_preedit(), None);
        keys(&mut e, "/de");
        e.compose("ル");
        assert_eq!(e.status().0, "/deル");
        assert_eq!(e.line_preedit(), Some("ル"));
        // Not searched for until it comes.
        assert_eq!(e.line, "de");
        e.compose("");
        keys(&mut e, "l");
        e.compose("た");
        // Dropped as the search runs.
        keys(&mut e, "\n");
        assert_eq!(e.cursor, Pos { page: 0, idx: 16 });
        assert_eq!(e.line_preedit(), None);
        keys(&mut e, ":");
        assert_eq!(e.status().0, ":");
    }

    #[test]
    fn notes_show_what_is_composed_until_it_comes() {
        let mut e = editor();
        // Only for a note being written, not one being placed.
        e.compose("に");
        assert_eq!(e.composing(), None);
        keys(&mut e, "i");
        e.compose("に");
        assert_eq!(e.composing(), None);
        // 21 cells wide, room for 12 letters as wide as the size.
        keys(&mut e, "0v20l\nメモ");
        let (_, before, x) = e.composing().unwrap();
        e.compose("日本");
        let texts = |e: &Editor| -> Vec<(String, Range<usize>)> {
            let still = Drawn::still(e.view.center);
            let shapes = e.shapes(still, still);
            let texts = shapes.into_iter().filter_map(|s| match s {
                Shape::Text { text, underline, .. } => Some((text, underline)),
                _ => None,
            });
            texts.collect()
        };
        assert_eq!(texts(&e), [("メモ日本|".to_owned(), 6..12)]);
        // It starts after the text typed, in the note as it will be.
        let (_, rect, at) = e.composing().unwrap();
        assert_eq!(at, x);
        assert_eq!(rect, before);
        assert_eq!(x, before.min.x + NOTE_PADDING + 2.0 * NOTE_SIZE);
        // Wrapped with the note, underlined on each row.
        e.compose("日本語の文章を書いています");
        let wrapped = "メモ日本語の文章を書いて\nいます";
        assert_eq!(texts(&e), [(format!("{wrapped}|"), 6..wrapped.len())]);
        assert!(e.composing().unwrap().1.height() > before.height());
        // Composed, it comes as keys.
        e.compose("");
        keys(&mut e, "日本語");
        assert_eq!(texts(&e), [("メモ日本語|".to_owned(), 15..15)]);
        // Starting a row of its own, where a row just filled breaks.
        keys(&mut e, "の文章を書いて");
        e.compose("い");
        assert_eq!(texts(&e), [("メモ日本語の文章を書いて\nい|".to_owned(), 37..40)]);
        assert_eq!(e.composing().unwrap().2, before.min.x + NOTE_PADDING);
        e.compose("か");
        keys(&mut e, "\x1b");
        let AnnotKind::Note { text, .. } = &e.annots[0].kind else { panic!() };
        assert_eq!(text, "メモ日本語の文章を書いて");
        assert_eq!(e.composing(), None);
        assert_eq!(texts(&e), [("メモ日本語の文章を書いて".to_owned(), 0..0)]);
    }

    #[test]
    fn what_is_composed_wraps_at_spaces_and_line_breaks() {
        let mut e = editor();
        let text = |e: &Editor| {
            let still = Drawn::still(e.view.center);
            let text = e.shapes(still, still).into_iter().find_map(|s| match s {
                Shape::Text { text, underline, .. } => Some((text, underline)),
                _ => None,
            });
            text.unwrap()
        };
        // 10 cells wide, room for 9 narrow letters.
        keys(&mut e, "i0v9l\nsee");
        let left = e.composing().unwrap().1.min.x + NOTE_PADDING;
        // As pinyin is composed, a syllable at a time.
        e.compose("ni hao ma");
        assert_eq!(text(&e), ("seeni hao\nma|".to_owned(), 3..12));
        assert_eq!(e.composing().unwrap().2, left + 3.0 * CHAR_WIDTH * NOTE_SIZE);
        // After a space that breaks the row, on the next.
        e.compose("");
        keys(&mut e, "ni hao ");
        e.compose("ma");
        assert_eq!(text(&e), ("seeni hao\nma|".to_owned(), 10..12));
        assert_eq!(e.composing().unwrap().2, left);
        // After a line break.
        e.compose("");
        keys(&mut e, "\u{8}\n");
        e.compose("ma");
        assert_eq!(text(&e), ("seeni hao\nma|".to_owned(), 10..12));
        assert_eq!(e.composing().unwrap().2, left);
    }

    #[test]
    fn ctrl_c_keeps_the_note() {
        let mut e = editor();
        keys(&mut e, "i\nhello");
        e.key(Key::Ctrl('c'));
        assert_eq!(e.mode, Mode::Normal);
        assert_eq!(e.annots.len(), 1);
    }

    #[test]
    fn ctrl_w_deletes_the_word_before() {
        let mut e = editor();
        keys(&mut e, "i\none two  ");
        let mut lines = Vec::new();
        for text in ["", "\nthree", "", "", ""] {
            keys(&mut e, text);
            e.key(Key::Ctrl('w'));
            lines.push(e.line.clone());
        }
        assert_eq!(lines, ["one ", "one \n", "one ", "", ""]);
    }

    #[test]
    fn visual_counts_are_capped() {
        let mut e = editor();
        keys(&mut e, &format!("v{}w", "9".repeat(25)));
        assert_eq!(e.cursor, e.text.last_until(usize::MAX).unwrap());
    }

    #[test]
    fn help_scrolls_and_closes() {
        let mut e = editor();
        keys(&mut e, "ves");
        let cursor = e.cursor;
        keys(&mut e, ":help\n");
        assert_eq!(e.mode, Mode::Help);
        assert!(e.status().0.starts_with("-- HELP --"));
        // Keys scroll the overview and leave the document alone.
        keys(&mut e, "jjjkxuiv");
        assert_eq!((e.mode, e.help_scroll, e.cursor, e.annots.len()), (Mode::Help, 2, cursor, 1));
        keys(&mut e, "gg");
        assert_eq!(e.help_scroll, 0);
        keys(&mut e, "G");
        assert_eq!(e.help_scroll, usize::MAX);
        keys(&mut e, "q");
        assert_eq!(e.mode, Mode::Normal);
        // It opens at the top again.
        keys(&mut e, ":h\n");
        assert_eq!((e.mode, e.help_scroll), (Mode::Help, 0));
        keys(&mut e, "\x1b");
        assert_eq!(e.mode, Mode::Normal);
    }

    #[test]
    fn help_lists_real_commands() {
        let mut e = editor();
        // Commands are named among the keys and in what they do, as in "also :x".
        let words = crate::help::SECTIONS.iter().flat_map(|s| s.keys).flat_map(|k| k.0.split(' ').chain(k.1.split(' ')));
        let commands: Vec<_> =
            words.map(|w| w.trim_matches([',', ';', '.', '(', ')'])).filter(|w| w.starts_with(':')).collect();
        assert!(commands.len() >= 5, "{commands:?}");
        for cmd in commands {
            let cmd = cmd.replace('N', "2");
            keys(&mut e, &format!("{cmd}\n"));
            assert!(!e.message.starts_with("not a command"), "{cmd}");
            e.mode = Mode::Normal;
        }
    }

    #[test]
    fn help_scrolls_within_the_end_drawn() {
        let mut e = editor();
        keys(&mut e, ":help\n");
        e.help_end = Some(5);
        // Several keys in one frame, before the app clamps again.
        keys(&mut e, "Gk");
        assert_eq!(e.help_scroll, 4);
        keys(&mut e, "jjjjjjk");
        assert_eq!(e.help_scroll, 4);
        e.key(Key::Ctrl('d'));
        assert_eq!(e.help_scroll, 5);
    }

    #[test]
    fn help_takes_commands() {
        let mut e = editor();
        keys(&mut e, "ves:help\njj:2");
        // The command line opens over the overview, and Esc goes back to it.
        assert_eq!((e.mode, e.help_shown()), (Mode::Command, true));
        keys(&mut e, "\x1b");
        assert_eq!((e.mode, e.help_scroll), (Mode::Help, 2));
        // As in Vim's help window, :q closes it rather than ViDF.
        assert!(keys(&mut e, ":q\n").is_empty());
        assert_eq!((e.mode, e.help_shown()), (Mode::Normal, false));
        // Other commands close it and run; the a of :qa does not reach
        // normal mode, where it would start a note.
        keys(&mut e, ":h\n:2\n");
        assert_eq!((e.mode, e.cursor.page), (Mode::Normal, 1));
        keys(&mut e, ":h\n:qa\n");
        assert_eq!(e.mode, Mode::Normal);
        assert!(e.message.starts_with("unsaved annotations"), "{:?}", e.message);
        assert_eq!(keys(&mut e, ":h\n:wq\n"), vec![Effect::Save]);
    }

    #[test]
    fn help_shows_messages() {
        let mut e = editor();
        keys(&mut e, "ves:help\n");
        // Closing the window is refused while the overview is open, and says why.
        assert!(!e.may_close());
        assert!(e.status().0.starts_with("unsaved annotations"), "{:?}", e.status());
        // Like in normal mode, the next key clears it.
        keys(&mut e, "j");
        assert_eq!(e.status().0, "-- HELP --");
    }

    #[test]
    fn quit_guards_unsaved_changes() {
        let mut e = editor();
        keys(&mut e, "ves");
        assert!(keys(&mut e, ":q\n").is_empty());
        assert!(keys(&mut e, ":qa\n").is_empty());
        assert_eq!(keys(&mut e, ":q!\n"), vec![Effect::Quit]);
    }

    /// Keys `s` after ^W.
    fn window_keys(e: &mut Editor, s: &str) -> Vec<Effect> {
        s.chars().flat_map(|c| [e.key(Key::Ctrl('w')), e.key(Key::Char(c))]).flatten().collect()
    }

    #[test]
    fn windows_split_off_look_on_their_own() {
        let mut e = editor();
        keys(&mut e, "w");
        let (cursor, view) = (e.cursor, e.view.center);
        keys(&mut e, ":sp\n");
        assert_eq!((e.window_count(), e.current_window()), (2, 1));
        // A copy of the window split, above it.
        assert_eq!((e.cursor, e.view.center), (cursor, view));
        assert_eq!(e.split.order(), [1, 0]);
        assert_ne!(e.window_id(0), e.window_id(1));
        keys(&mut e, "2gg:zoom 50\n");
        assert_eq!(e.cursor.page, 1);
        // The other window is where it was, and the status says where each is.
        assert_eq!((e.window_view(0).center, e.window_view(0).zoom), (view, 1.0));
        assert_eq!(e.window_ruler(0), "1/2  100%");
        assert_eq!(e.window_ruler(1), "2/2  50%");
        assert!(!e.status().1.contains("50%"));
        window_keys(&mut e, "w");
        assert_eq!((e.current_window(), e.cursor, e.view.zoom), (0, cursor, 1.0));
        window_keys(&mut e, "w");
        assert_eq!((e.current_window(), e.cursor.page), (1, 1));
        // :vsplit splits the other way, left of the current one.
        keys(&mut e, ":vs\n");
        assert_eq!(e.split.order(), [2, 1, 0]);
        assert_eq!(e.view.zoom, 0.5);
    }

    #[test]
    fn windows_go_by_their_order_on_screen() {
        let mut e = editor();
        keys(&mut e, ":sp\n:sp\n");
        // 2 above 1 above 0.
        assert_eq!(e.current_window(), 2);
        window_keys(&mut e, "w");
        assert_eq!(e.current_window(), 1);
        window_keys(&mut e, "W");
        assert_eq!(e.current_window(), 2);
        window_keys(&mut e, "W");
        assert_eq!(e.current_window(), 0);
        // With a count, to the window counted, or the last.
        keys(&mut e, "2");
        window_keys(&mut e, "w");
        assert_eq!(e.current_window(), 1);
        keys(&mut e, "9");
        window_keys(&mut e, "w");
        assert_eq!(e.current_window(), 0);
        // Back to the one before, and back again.
        window_keys(&mut e, "p");
        assert_eq!(e.current_window(), 1);
        window_keys(&mut e, "p");
        assert_eq!(e.current_window(), 0);
    }

    #[test]
    fn windows_close_as_in_vim() {
        let mut e = editor();
        keys(&mut e, "ves");
        assert_eq!(refused(&mut e, ":clo\n"), 1);
        keys(&mut e, ":sp\nw");
        let moved = e.cursor;
        // Unsaved annotations stay with the document, shown in the other.
        assert!(keys(&mut e, ":q\n").is_empty());
        assert_eq!((e.window_count(), e.current_window()), (1, 0));
        assert_ne!(e.cursor, moved);
        // The last one quits.
        assert!(keys(&mut e, ":q\n").is_empty());
        assert_eq!(keys(&mut e, ":q!\n"), [Effect::Quit]);
        // ^W c, ^W q and :close close one, ^W o and :only all others.
        keys(&mut e, ":sp\n:vs\n:sp\n");
        assert_eq!(e.window_count(), 4);
        window_keys(&mut e, "c");
        assert!(window_keys(&mut e, "q").is_empty());
        keys(&mut e, ":close\n");
        assert_eq!(e.window_count(), 1);
        keys(&mut e, ":sp\n:sp\n");
        window_keys(&mut e, "o");
        assert_eq!((e.window_count(), e.split.clone()), (1, Split::Window(0)));
        keys(&mut e, ":sp\n:on\n");
        assert_eq!(e.window_count(), 1);
        assert_eq!(refused(&mut e, ":only\n"), 0);
        assert_eq!(e.message, "already only one window");
        // ^W p has no window to go back to.
        e.key(Key::Ctrl('w'));
        assert_eq!(refused(&mut e, "p"), 1);
        // Nor ^W w and ^W W one to go to, but for the first counted, as in Vim.
        for (count, k, n) in [("", 'w', 1), ("", 'W', 1), ("1", 'w', 0), ("2", 'W', 1)] {
            keys(&mut e, count);
            e.key(Key::Ctrl('w'));
            assert_eq!(refused(&mut e, &k.to_string()), n, "{count}{k}");
        }
    }

    #[test]
    fn window_commands_close_the_window_counted() {
        let mut e = editor_pages(&[true, true, true]);
        // On pages 3, 2 and 1 down the screen, the top one current.
        keys(&mut e, ":sp\nJ:sp\nJ");
        assert_eq!(e.split.order(), [2, 1, 0]);
        // The second goes, and the current one stays as it was.
        keys(&mut e, "2");
        window_keys(&mut e, "c");
        assert_eq!((e.window_count(), e.cursor.page, e.window_ruler(0)), (2, 2, "1/3  100%".into()));
        // Past the last, the last.
        keys(&mut e, "9");
        assert!(window_keys(&mut e, "q").is_empty());
        assert_eq!((e.window_count(), e.cursor.page), (1, 2));
        // The one counted is the one left.
        keys(&mut e, ":sp\ngg2");
        window_keys(&mut e, "o");
        assert_eq!((e.window_count(), e.cursor.page), (1, 2));
    }

    #[test]
    fn writing_closes_the_window_and_quits_with_the_last() {
        let mut e = editor();
        keys(&mut e, "ves:sp\n");
        assert_eq!(keys(&mut e, "ZZ"), [Effect::Save]);
        assert_eq!(e.window_count(), 1);
        e.saved(Ok((e.annots.clone(), e.canvas.clone())));
        keys(&mut e, ":vs\n");
        assert!(keys(&mut e, ":x\n").is_empty());
        assert_eq!(keys(&mut e, ":vs\n:xa\n"), [Effect::Quit]);
        keys(&mut e, ":only\n:sp\n");
        assert!(keys(&mut e, "ZQ").is_empty());
        assert_eq!(keys(&mut e, "ZQ"), [Effect::Quit]);
    }

    #[test]
    fn windows_are_split_while_there_is_room() {
        // 400 high: 200, then 100, then too little.
        let mut e = editor();
        for i in 1..=2 {
            keys(&mut e, ":sp\n");
            e.resize_window(e.current_window(), Vec2::new(624.0, 400.0 / (1 << i) as f32));
        }
        assert_eq!(refused(&mut e, ":sp\n"), 1);
        assert_eq!((e.window_count(), e.message.as_str()), (3, "not enough room"));
        assert_eq!(refused(&mut e, ":vs\n"), 0);
    }

    #[test]
    fn each_window_lays_out_the_pages_its_own_way() {
        let mut e = editor_pages(&[true, true, true]);
        keys(&mut e, ":vs\n:layout 1 3\n");
        // Page 2 is left out here, so gone past, but not in the other.
        keys(&mut e, "J");
        assert_eq!(e.cursor.page, 2);
        window_keys(&mut e, "w");
        assert_eq!(*e.view.layout(), Layout::vertical(3));
        keys(&mut e, "J");
        assert_eq!(e.cursor.page, 1);
        window_keys(&mut e, "w");
        keys(&mut e, "K");
        assert_eq!(e.cursor.page, 0);
    }

    #[test]
    fn leaving_a_window_leaves_its_selection() {
        let mut e = editor();
        keys(&mut e, ":sp\nvw");
        window_keys(&mut e, "w");
        assert_eq!(e.mode, Mode::Normal);
        let mut out = Vec::new();
        let d = Drawn::still(e.view.center);
        keys(&mut e, "vw");
        // Shown in its own window only.
        for i in 0..2 {
            let shapes = e.window_shapes(i, d, d);
            out.push(shapes.iter().filter(|s| matches!(s, Shape::Quad { color: SELECTION, .. })).count());
        }
        assert_eq!(out, [1, 0]);
    }

    #[test]
    fn windows_made_smaller_keep_the_cursor_on_screen() {
        let mut e = editor();
        // On page 2: at the top of the document, the view kept on it
        // would show the cursor however small the window.
        keys(&mut e, "J");
        e.view.place(e.cursor_world().unwrap().center().y, 0.9);
        let on_screen = |e: &Editor| e.view.viewport().contains(e.cursor_world().unwrap().center());
        assert!(on_screen(&e));
        keys(&mut e, ":sp\n");
        e.resize_window(1, Vec2::new(624.0, 180.0));
        assert!(on_screen(&e));
        // Not a window it is off screen in.
        window_keys(&mut e, "w");
        keys(&mut e, "G");
        e.view.scroll(Vec2::new(0.0, 1e6));
        let center = e.view.center;
        e.resize_window(0, Vec2::new(624.0, 180.0));
        assert!(!on_screen(&e));
        assert_eq!(e.view.center.x, center.x);
    }

    #[test]
    fn windows_made_smaller_keep_the_cursor_on_screen_while_searching_in_another() {
        let mut e = editor();
        keys(&mut e, "J");
        e.view.place(e.cursor_world().unwrap().center().y, 0.9);
        keys(&mut e, ":sp\n/");
        // The search moves the view of the current window only.
        e.resize_window(0, Vec2::new(624.0, 180.0));
        e.key(Key::Esc);
        window_keys(&mut e, "w");
        assert_eq!(e.current_window(), 0);
        assert!(e.view.viewport().contains(e.cursor_world().unwrap().center()));
    }

    #[test]
    fn windows_made_smaller_keep_the_cursor_on_screen_as_a_command_is_typed() {
        let mut e = editor();
        keys(&mut e, "J");
        e.view.place(e.cursor_world().unwrap().center().y, 0.9);
        // Unlike a search, a command typed does not move the view.
        keys(&mut e, ":");
        e.resize_window(0, Vec2::new(624.0, 180.0));
        assert!(e.view.viewport().contains(e.cursor_world().unwrap().center()));
    }

    #[test]
    fn windows_made_smaller_keep_a_note_being_placed_or_written_on_screen() {
        let mut e = editor();
        let shown = |e: &Editor, r: Rect| {
            let (r, view) = (e.view.rect_to_world(0, r), e.view.viewport());
            view.contains(r.min) && view.contains(r.max)
        };
        // At the bottom of the screen, below its glyph, which is hidden.
        keys(&mut e, "i3J");
        e.resize_window(0, Vec2::new(624.0, 200.0));
        assert!(shown(&e, e.placing.unwrap().rect()));
        keys(&mut e, "\nhi");
        e.resize_window(0, Vec2::new(624.0, 100.0));
        let (_, at, width, _) = e.insert.unwrap();
        assert!(shown(&e, note_rect(at, width, "hi", NOTE_SIZE)));
    }

    #[test]
    fn goes_to_the_window_beside() {
        let mut e = editor();
        // 1 | 2
        //   | 0
        keys(&mut e, ":vs\n");
        window_keys(&mut e, "l");
        keys(&mut e, ":sp\n");
        assert_eq!(e.split.order(), [1, 2, 0]);
        let at = |e: &mut Editor, k: &str| {
            let before = e.refused;
            window_keys(e, k);
            (e.current_window(), e.refused - before)
        };
        assert_eq!(at(&mut e, "j"), (0, 0));
        assert_eq!(at(&mut e, "j"), (0, 1));
        assert_eq!(at(&mut e, "h"), (1, 0));
        assert_eq!(at(&mut e, "h"), (1, 1));
        // Along the cursor's line, at the top of 1, so to the top of 2.
        assert!(e.cursor_world().unwrap().max.y > e.view.viewport().center().y);
        assert_eq!(at(&mut e, "l"), (2, 0));
        assert_eq!(at(&mut e, "k"), (2, 1));
        keys(&mut e, "3");
        assert_eq!(at(&mut e, "j"), (0, 0));
        // A selection is left, and the arrow keys go too.
        keys(&mut e, "v");
        e.key(Key::Ctrl('w'));
        e.key(Key::Left);
        assert_eq!((e.current_window(), e.mode), (1, Mode::Normal));
    }

    #[test]
    fn windows_show_the_pages_the_current_one_leaves_out() {
        let mut e = editor_pages(&[true, true, true]);
        // The cursor at the top of page 2, low on the screen, which is
        // mostly of page 1; then page 2 is left out of the window split off.
        keys(&mut e, "Jzb:sp\n:layout 1 3\n/alpha\n");
        let other = e.window_view(0);
        assert!(!e.view.laid_out(1) && other.current_page() == 0 && other.shows(1));
        // The other window still says its cursor is there, and outlines
        // the matches there.
        assert_eq!(e.window_ruler(0), "2/3  100%");
        let still = Drawn::still(other.center);
        let outlined = e.window_shapes(0, still, still).iter().any(|s| matches!(s, Shape::Outline { page: 1, .. }));
        assert!(outlined);
    }

    #[test]
    fn notes_being_written_show_only_in_windows_laying_out_their_page() {
        let mut e = editor();
        keys(&mut e, ":sp\n:layout 2-2\n");
        window_keys(&mut e, "w");
        keys(&mut e, "i\nx");
        let typed = |e: &Editor, i: usize| {
            let still = Drawn::still(e.window_view(i).center);
            e.window_shapes(i, still, still).iter().any(|s| matches!(s, Shape::Text { text, .. } if text == "x|"))
        };
        assert_eq!((typed(&e, 0), typed(&e, 1)), (true, false));
    }

    #[test]
    fn notes_being_placed_show_only_in_their_window() {
        let mut e = editor();
        keys(&mut e, ":sp\ni");
        let placing = |e: &Editor, i: usize| {
            let still = Drawn::still(e.window_view(i).center);
            e.window_shapes(i, still, still).iter().any(|s| matches!(s, Shape::Quad { color: PLACING, .. }))
        };
        let other = 1 - e.current;
        assert_eq!((placing(&e, e.current), placing(&e, other)), (true, false));
    }

    #[test]
    fn close_over_the_help_closes_it_rather_than_a_window() {
        for start in ["", ":sp\n"] {
            let mut e = editor();
            keys(&mut e, start);
            let n = e.window_count();
            keys(&mut e, ":h\n");
            assert_eq!(refused(&mut e, ":clo\n"), 0, "{start:?}");
            assert_eq!((e.mode, e.help_shown(), e.window_count()), (Mode::Normal, false, n), "{start:?}");
        }
    }

    #[test]
    fn ctrl_v_splits_after_ctrl_w_and_pastes_where_text_goes() {
        let mut e = editor();
        // As egui no longer turns it into a paste, it comes as a key.
        e.key(Key::Ctrl('w'));
        assert!(e.key(Key::Ctrl('v')).is_empty());
        assert_eq!(e.window_count(), 2);
        assert_eq!(e.split.order(), [1, 0]);
        assert!(matches!(e.split, Split::Across(_)));
        // Alone, it asks for the clipboard where text goes, and is refused
        // where it would run as keys.
        assert_eq!(refused(&mut e, ""), 0);
        assert!(e.key(Key::Ctrl('v')).is_empty());
        assert!(e.message.starts_with("paste into"));
        keys(&mut e, "v");
        assert!(e.key(Key::Ctrl('v')).is_empty());
        assert_eq!(e.mode, Mode::Visual { line: false });
        keys(&mut e, "\x1bi\n");
        assert_eq!(e.key(Key::Ctrl('v')), [Effect::Paste]);
        keys(&mut e, "\x1b:");
        assert_eq!(e.key(Key::Ctrl('v')), [Effect::Paste]);
        keys(&mut e, "\x1b/");
        assert_eq!(e.key(Key::Ctrl('v')), [Effect::Paste]);
        keys(&mut e, "\x1bs");
        assert_eq!(e.key(Key::Ctrl('v')), [Effect::Paste]);
    }

    #[test]
    fn a_click_puts_the_cursor_on_the_text_nearest_to_it() {
        let mut e = editor();
        let at = |e: &Editor, page: usize, x: f32, y: f32| e.view.to_world(page, Vec2::new(x, y));
        let center = e.view.center;
        // On a letter, the g of gamma.
        assert!(e.click(0, at(&e, 0, 119.0, 105.0)));
        assert_eq!(e.cursor, Pos { page: 0, idx: 11 });
        // Past the end of a line, its last letter, and below the text, the
        // letter above on the last line.
        e.click(0, at(&e, 0, 500.0, 118.0));
        assert_eq!(e.cursor, Pos { page: 0, idx: 28 });
        e.click(0, at(&e, 0, 64.0, 300.0));
        assert_eq!(e.cursor, Pos { page: 0, idx: 18 });
        // Beside the page, the nearest on it.
        e.click(0, at(&e, 0, -50.0, 105.0));
        assert_eq!(e.cursor, Pos { page: 0, idx: 0 });
        // The page stays where it is under the pointer.
        assert_eq!(e.view.center, center);
        // A command begun is dropped, as a count.
        keys(&mut e, "3");
        e.click(0, at(&e, 0, 53.0, 105.0));
        keys(&mut e, "w");
        assert_eq!(e.cursor, Pos { page: 0, idx: 6 });
        // Text off the edge is shown, scrolled to no further than that.
        e.click(0, at(&e, 1, 53.0, 105.0));
        assert_eq!(e.cursor, Pos { page: 1, idx: 0 });
        let (v, r) = (e.view.viewport(), e.cursor_world().unwrap());
        assert!((r.min.y - v.min.y).abs() < 1e-3 && v.contains(r.center()), "{r:?} in {v:?}");
    }

    #[test]
    fn a_click_takes_its_window_and_leaves_the_cursor_of_the_one_left() {
        let mut e = editor();
        keys(&mut e, ":vs\nw");
        let other = 1 - e.current_window();
        let at = e.window_view(other).to_world(0, Vec2::new(119.0, 105.0));
        assert!(e.click(other, at));
        assert_eq!((e.current_window(), e.cursor), (other, Pos { page: 0, idx: 11 }));
        window_keys(&mut e, "p");
        assert_eq!(e.cursor, Pos { page: 0, idx: 6 });
        // On a page with no text, the window is taken all the same.
        let mut e = editor_pages(&[true, false]);
        keys(&mut e, ":sp\nw");
        let other = 1 - e.current_window();
        let at = e.window_view(other).page_rect(1).center();
        assert!(e.click(other, at));
        assert_eq!((e.current_window(), e.cursor), (other, Pos { page: 0, idx: 0 }));
    }

    #[test]
    fn dragging_from_a_click_selects_to_where_the_pointer_is() {
        let mut e = editor();
        let at = |e: &Editor, idx: usize| e.glyph_world(Pos { page: 0, idx }).unwrap().center();
        assert!(e.click(0, at(&e, 6)));
        // Still on the letter clicked, nothing is selected.
        assert!(!e.select_to(at(&e, 6)));
        assert_eq!(e.mode, Mode::Normal);
        assert!(e.select_to(at(&e, 11)));
        assert_eq!((e.mode, e.selection()), (Mode::Visual { line: false }, (Pos { page: 0, idx: 6 }, Pos { page: 0, idx: 11 })));
        // Back past where it began, from there still.
        assert!(e.select_to(at(&e, 2)));
        assert_eq!(e.selection(), (Pos { page: 0, idx: 2 }, Pos { page: 0, idx: 6 }));
        // The next click ends it.
        assert!(e.click(0, at(&e, 0)));
        assert_eq!(e.mode, Mode::Normal);
        // Not as a command is typed, nor on the canvas.
        keys(&mut e, ":");
        assert!(!e.select_to(at(&e, 11)));
        keys(&mut e, "\x1bgc");
        assert!(!e.select_to(Vec2::ZERO));
        assert_eq!(e.mode, Mode::Normal);
    }

    #[test]
    fn dragging_from_a_click_on_no_text_selects_nothing() {
        let mut e = editor_pages(&[true, false, true]);
        // Down to the foot of the page with none, and the top of the next
        // above its text, with no text on screen to keep the cursor to.
        e.pan_pages(0, Vec2::new(0.0, -1312.0));
        assert_eq!(e.cursor, Pos { page: 0, idx: 0 });
        assert!(e.click(0, e.view.to_world(1, Vec2::new(300.0, 700.0))));
        // Not from the cursor, off screen, two pages up.
        assert!(!e.select_to(e.view.to_world(2, Vec2::new(53.0, 50.0))));
        assert_eq!((e.mode, e.cursor), (Mode::Normal, Pos { page: 0, idx: 0 }));
        // From text clicked, still.
        assert!(e.click(0, e.view.to_world(2, Vec2::new(53.0, 50.0))));
        assert!(e.select_to(e.view.to_world(2, Vec2::new(119.0, 105.0))));
        assert_eq!(e.selection(), (Pos { page: 2, idx: 0 }, Pos { page: 2, idx: 11 }));
    }

    #[test]
    fn a_click_ends_a_selection_and_a_note_but_not_a_command_being_typed() {
        let mut e = editor();
        let at = |e: &Editor, idx: usize| e.glyph_world(Pos { page: 0, idx }).unwrap().center();
        keys(&mut e, "vw");
        assert!(e.click(0, at(&e, 11)));
        assert_eq!((e.mode, e.cursor.idx), (Mode::Normal, 11));
        // A note being written is written first, with what is composed
        // for it dropped.
        keys(&mut e, "i\nhi");
        e.compose("x");
        assert!(e.click(0, at(&e, 0)));
        assert_eq!((e.mode, e.annots.len(), e.cursor.idx, e.preedit.as_str()), (Mode::Normal, 1, 0, ""));
        let AnnotKind::Note { text, .. } = &e.annots[0].kind else { panic!() };
        assert_eq!(text, "hi");
        // Nothing where keys are taken for something else.
        for begun in [":", "/a", "s", "i"] {
            keys(&mut e, begun);
            let before = (e.mode, e.cursor, e.line.clone());
            assert!(!e.click(0, at(&e, 11)), "{begun}");
            assert_eq!((e.mode, e.cursor, e.line.clone()), before, "{begun}");
            keys(&mut e, "\x1b");
        }
        // Nor on a window showing the canvas, where the pointer draws.
        keys(&mut e, ":vs\ngc");
        let (canvas, pages) = (e.current_window(), 1 - e.current_window());
        assert!(!e.click(canvas, Vec2::ZERO));
        // What keys move there is dropped where it is by a click on pages.
        keys(&mut e, "iab\x1bml");
        assert_eq!(e.mode, Mode::Move);
        let at = e.window_view(pages).to_world(0, Vec2::new(119.0, 105.0));
        assert!(e.click(pages, at));
        assert_eq!((e.mode, e.current_window(), e.cursor.idx), (Mode::Normal, pages, 11));
        assert_eq!(e.canvas[0].bounds().min, Vec2::new(crate::canvas::CELL.x, 0.0));
    }

    #[test]
    fn the_wheel_scrolls_the_pages_of_any_window_and_keeps_its_cursor_on_screen() {
        let lines = [("aaa", 50.0, 100.0), ("bbb", 50.0, 200.0), ("ccc", 50.0, 300.0), ("ddd", 50.0, 400.0)];
        let mut e = editor_with(&lines);
        let center = e.view.center;
        // The content goes up as it is dragged up, and the cursor, left
        // off the top, onto the first line still on screen.
        e.pan_pages(0, Vec2::new(0.0, -150.0));
        assert_eq!((e.view.center, e.cursor), (center - Vec2::new(0.0, 150.0), Pos { page: 0, idx: 3 }));
        // On screen, it stays where it is.
        e.pan_pages(0, Vec2::new(0.0, 150.0));
        assert_eq!((e.view.center, e.cursor), (center, Pos { page: 0, idx: 3 }));
        // In a window not current, which it does not go to.
        keys(&mut e, "gg:sp\n");
        let (other, center) = (1 - e.current_window(), e.view.center);
        e.pan_pages(other, Vec2::new(0.0, -150.0));
        assert_eq!((e.window_view(other).center, e.windows[other].cursor.idx), (center - Vec2::new(0.0, 150.0), 3));
        assert_eq!((e.current_window(), e.view.center, e.cursor.idx), (1 - other, center, 0));
    }

    #[test]
    fn the_wheel_scrolls_the_pages_whatever_keys_are_taken_for() {
        let lines = [("aaa", 50.0, 100.0), ("bbb", 50.0, 200.0), ("ccc", 50.0, 300.0), ("ddd", 50.0, 400.0)];
        let down = Vec2::new(0.0, -150.0);
        // A selection reaches on to where the cursor is kept on screen.
        let mut e = editor_with(&lines);
        keys(&mut e, "v");
        e.pan_pages(0, down);
        assert_eq!((e.mode, e.selection()), (Mode::Visual { line: false }, (Pos { page: 0, idx: 0 }, Pos { page: 0, idx: 3 })));
        // A note being placed stays by its text, which the cursor is on
        // again once it is written or dropped.
        let mut e = editor_with(&lines);
        let center = e.view.center;
        keys(&mut e, "i");
        e.pan_pages(0, down);
        assert_eq!((e.view.center, e.cursor.idx), (center + down, 0));
        // A search typed shows the view as it was once left, the cursor
        // where it was.
        let mut e = editor_with(&lines);
        keys(&mut e, "/c");
        e.pan_pages(0, down);
        assert_eq!((e.view.center, e.cursor.idx), (center + down, 0));
        keys(&mut e, "\x1b");
        assert_eq!((e.view.center, e.cursor.idx), (center, 0));
        // A jump labels the matches now on screen.
        let mut e = editor_with(&lines);
        keys(&mut e, "sb");
        assert_eq!(e.jump.targets.len(), 3);
        e.pan_pages(0, Vec2::new(0.0, -250.0));
        assert!(e.jump.targets.is_empty());
    }

    #[test]
    fn the_wheel_keeps_a_selection_from_reaching_across_a_hidden_page() {
        let mut e = editor_pages(&[true, true, true, true]);
        keys(&mut e, ":layout 1 3-4\nggv");
        let before = (e.cursor, e.view.center, e.refused);
        // Sideways, to where the text of the first page is off screen and
        // that of the third, beside it, on it: the second is left out.
        e.pan_pages(0, Vec2::new(-700.0, 0.0));
        assert_eq!((e.cursor, e.view.center, e.refused), (before.0, before.1, before.2 + 1));
        assert_eq!(e.message, "a page between is hidden");
        // With no selection the cursor goes there.
        keys(&mut e, "\x1b");
        e.pan_pages(0, Vec2::new(-700.0, 0.0));
        assert_eq!((e.cursor.page, e.view.center), (2, before.1 + Vec2::new(700.0, 0.0)));
    }

    #[test]
    fn a_pinch_zooms_the_pages_of_any_window_about_where_it_is() {
        let lines = [("aaa", 50.0, 100.0), ("bbb", 50.0, 200.0), ("ccc", 50.0, 300.0), ("ddd", 50.0, 400.0)];
        let mut e = editor_with(&lines);
        keys(&mut e, ":sp\n");
        let other = 1 - e.current_window();
        // About the c of the third line, which stays where it is on
        // screen as the first leaves it, and the cursor for the second.
        let c = Pos { page: 0, idx: 6 };
        let on_screen = |e: &Editor| e.window_view(other).to_world(0, e.text.glyph(c).unwrap().quad.ul) - e.window_view(other).center;
        let (before, at) = (on_screen(&e), e.window_view(other).to_world(0, e.text.glyph(c).unwrap().quad.ul));
        e.zoom_pages_at(other, 2.0, at);
        assert_eq!(e.window_view(other).zoom, 2.0);
        assert!((on_screen(&e) - before).length() < 1e-3);
        assert_eq!(e.windows[other].cursor.idx, 3);
        assert_eq!((e.current_window(), e.view.zoom, e.cursor.idx), (1 - other, 1.0, 0));
    }

    #[test]
    fn a_pinch_refused_leaves_the_pages_at_their_zoom() {
        let mut e = editor_pages(&[true, true, true, true]);
        keys(&mut e, ":layout 1 3-4\nggv");
        let before = (e.cursor, e.view.center, e.view.zoom, e.refused);
        // In on the third page, beside the first, past the second, left
        // out: the selection would reach on to the text there.
        let at = e.view.to_world(2, Vec2::new(60.0, 105.0));
        e.zoom_pages_at(0, 4.0, at);
        assert_eq!((e.cursor, e.view.center, e.view.zoom, e.refused), (before.0, before.1, before.2, before.3 + 1));
        keys(&mut e, "\x1b");
        e.zoom_pages_at(0, 4.0, at);
        assert_eq!((e.cursor.page, e.view.zoom), (2, 4.0));
    }

    #[test]
    fn a_search_left_shows_the_view_as_it_was_however_it_was_zoomed() {
        let lines = [("aaa", 50.0, 100.0), ("bbb", 50.0, 200.0), ("ccc", 50.0, 300.0), ("ddd", 50.0, 400.0)];
        let mut e = editor_with(&lines);
        let view = (e.view.center, e.view.zoom);
        keys(&mut e, "/c");
        e.zoom_pages_at(0, 2.0, e.view.to_world(0, Vec2::new(50.0, 300.0)));
        keys(&mut e, "\x1b");
        assert_eq!((e.view.center, e.view.zoom), view);
        // As where a search from a selection is refused.
        let mut e = editor_pages(&[true, true, true, true]);
        keys(&mut e, ":layout 1 3 | 4\nv");
        let (first, view) = (e.cursor, (e.view.center, e.view.zoom));
        keys(&mut e, "/alpha");
        e.zoom_pages_at(0, 2.0, e.view.center);
        keys(&mut e, "\n");
        assert_eq!((e.cursor, e.view.center, e.view.zoom), (first, view.0, view.1));
    }
}
