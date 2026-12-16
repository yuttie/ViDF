//! Pages placed by a layout, and the viewport over them.
//!
//! The layout has its top edge at y = 0 and is centred on x = 0. World
//! units are logical pixels: a page point maps to `zoom` world units,
//! and world y grows upwards as in Bevy.

use crate::geom::{Rect, Vec2};
use crate::layout::Layout;
use crate::pdf::PageInfo;

const PAGE_GAP: f32 = 12.0;
pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 8.0;
/// Seconds for a glide to close all but 1/e of the way to the view.
const GLIDE_TIME: f32 = 0.04;
/// How near a glide gets to the view before it lands, in logical pixels.
const GLIDE_LANDS: f32 = 0.25;
/// Share of a frame's glide that its motion blur spans, as a camera's
/// shutter open half the frame.
const SHUTTER: f32 = 0.5;

/// The corners of a quad, in world positions.
type Corners = [Vec2; 4];

#[derive(Clone, Default)]
pub struct View {
    pub pages: Vec<PageInfo>,
    layout: Layout,
    /// The centre x and the top of each page in points from the middle
    /// of the top edge of the layout, none for pages left out.
    at: Vec<Option<Vec2>>,
    /// The size of the layout, in points.
    extent: Vec2,
    /// The rows with pages laid out in them, top to bottom.
    rows: Vec<Row>,
    /// Bumped each time the pages are laid out, after which world
    /// positions are of other places.
    layouts: u64,
    pub zoom: f32,
    /// World position at the centre of the viewport.
    pub center: Vec2,
    /// Viewport size in logical pixels.
    pub size: Vec2,
}

impl View {
    pub fn new(pages: Vec<PageInfo>, size: Vec2) -> Self {
        let layout = Layout::vertical(pages.len());
        let mut v = View { pages, zoom: 1.0, size, ..Default::default() };
        v.set_layout(layout);
        v.fit_layout_width();
        // At the top left, as far in from the left as fitting the width
        // leaves, so that the layout is centred across the screen.
        v.center = Vec2::new(v.size.x / 2.0 - PAGE_GAP - v.extent.x * v.zoom / 2.0, PAGE_GAP * v.zoom - v.size.y / 2.0);
        v.clamp();
        v
    }

    /// A view of the canvas, which has no pages to keep it to, at `zoom`,
    /// with the canvas's origin at the top left, `inset` canvas units in
    /// from the corner.
    pub fn canvas(size: Vec2, zoom: f32, inset: f32) -> Self {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let center = Vec2::new(size.x / 2.0, -size.y / 2.0) - Vec2::new(inset, -inset) * zoom;
        View { zoom, center, size, ..Default::default() }
    }

    /// Where a point of the canvas is in world units, as a point of a page
    /// is: a canvas unit is `zoom` of them, and y grows up.
    pub fn canvas_to_world(&self, p: Vec2) -> Vec2 {
        Vec2::new(p.x, -p.y) * self.zoom
    }

    /// The point of the canvas at world position `w`.
    pub fn canvas_at(&self, w: Vec2) -> Vec2 {
        Vec2::new(w.x, -w.y) / self.zoom
    }

    /// Zooms by `factor`, keeping the point of the canvas `p` where it is
    /// on screen.
    pub fn zoom_canvas_about(&mut self, factor: f32, p: Vec2) {
        let off = self.canvas_to_world(p) - self.center;
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.center = self.canvas_to_world(p) - off;
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Lays the pages out by `layout`, at the same zoom and centre.
    pub fn set_layout(&mut self, layout: Layout) {
        let sizes: Vec<_> = self.pages.iter().map(|p| p.size).collect();
        (self.at, self.extent) = layout.place(&sizes, PAGE_GAP);
        self.rows = layout
            .rows()
            .filter_map(|pages| {
                let pages: Vec<usize> = pages.collect();
                let top = self.at(*pages.first()?).y;
                let bottom = pages.iter().map(|&p| top + self.pages[p].size.y).fold(top, f32::max);
                Some(Row { top, bottom, pages })
            })
            .collect();
        self.layout = layout;
        self.layouts += 1;
        self.clamp();
    }

    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Whether `page` is in the layout rather than left out.
    pub fn laid_out(&self, page: usize) -> bool {
        self.at.get(page).is_some_and(Option::is_some)
    }

    /// The first page in the layout from `page` on, or the last before
    /// it; `page` itself if none is.
    pub fn nearest_laid_out(&self, page: usize) -> usize {
        (page..self.pages.len()).chain((0..page).rev()).find(|&p| self.laid_out(p)).unwrap_or(page)
    }

    /// The page in the layout `n` on from `page`, back if `n` is negative,
    /// as far as there are.
    pub fn laid_out_from(&self, page: usize, n: isize) -> usize {
        let (k, laid_out) = (n.unsigned_abs(), |p: &usize| self.laid_out(*p));
        let found = if n < 0 {
            (0..page).rev().filter(laid_out).take(k).last()
        } else {
            (page + 1..self.pages.len()).filter(laid_out).take(k).last()
        };
        found.unwrap_or(page)
    }

    /// Where a page is, at the top of the layout if it is left out, so
    /// that what is on it should be drawn only if `laid_out`.
    fn at(&self, page: usize) -> Vec2 {
        self.at[page].unwrap_or_default()
    }

    pub fn to_world(&self, page: usize, p: Vec2) -> Vec2 {
        let info = &self.pages[page];
        let local = p - info.origin;
        let at = self.at(page);
        Vec2::new((at.x + local.x - info.size.x / 2.0) * self.zoom, -(at.y + local.y) * self.zoom)
    }

    /// The point of `page` at world position `w`, which may be off the page.
    pub fn to_page(&self, page: usize, w: Vec2) -> Vec2 {
        let info = &self.pages[page];
        let at = self.at(page);
        let local = Vec2::new(w.x / self.zoom - at.x + info.size.x / 2.0, -w.y / self.zoom - at.y);
        local + info.origin
    }

    /// The corners of `page` with the least and the most x and y, in
    /// points from the middle of the top edge of the layout, y down.
    fn bounds(&self, page: usize) -> (Vec2, Vec2) {
        let (at, size) = (self.at(page), self.pages[page].size);
        let min = Vec2::new(at.x - size.x / 2.0, at.y);
        (min, min + size)
    }

    /// How far `page` is from `p`, in points from the middle of the top
    /// edge of the layout, y down, squared.
    fn away(&self, page: usize, p: Vec2) -> f32 {
        let (min, max) = self.bounds(page);
        (p - p.clamp(min, max)).length_squared()
    }

    /// The page laid out under world position `w` (the nearest one off
    /// the pages, the first of those as near) and the point on it nearest
    /// to `w`.
    pub fn from_world(&self, w: Vec2) -> Option<(usize, Vec2)> {
        let p = Vec2::new(w.x, -w.y) / self.zoom;
        // From the row at `p` out, and in each from the page at `p` out,
        // until none further could be as near as the nearest yet.
        let mut nearest: Option<(f32, usize)> = None;
        let beyond = |d: f32, nearest: Option<(f32, usize)>| nearest.is_some_and(|(n, _)| d > n);
        let row_away = |r: usize| (self.rows[r].top - p.y).max(p.y - self.rows[r].bottom).max(0.0);
        for (r, dy) in outwards(self.rows.len(), self.rows.partition_point(|row| row.bottom < p.y), row_away) {
            if beyond(dy * dy, nearest) {
                break;
            }
            let pages = &self.rows[r].pages;
            let page_away = |i: usize| {
                let (min, max) = self.bounds(pages[i]);
                (min.x - p.x).max(p.x - max.x).max(0.0)
            };
            for (i, dx) in outwards(pages.len(), pages.partition_point(|&q| self.bounds(q).1.x < p.x), page_away) {
                if beyond(dx * dx + dy * dy, nearest) {
                    break;
                }
                let found = (self.away(pages[i], p), pages[i]);
                if nearest.is_none_or(|n| found < n) {
                    nearest = Some(found);
                }
            }
        }
        let page = nearest?.1;
        let info = &self.pages[page];
        Some((page, self.to_page(page, w).clamp(info.origin, info.origin + info.size)))
    }

    pub fn page_rect(&self, page: usize) -> Rect {
        let info = &self.pages[page];
        let a = self.to_world(page, info.origin);
        let b = self.to_world(page, info.origin + info.size);
        Rect::from_corners(a, b)
    }

    pub fn rect_to_world(&self, page: usize, r: Rect) -> Rect {
        Rect::from_corners(self.to_world(page, r.min), self.to_world(page, r.max))
    }

    pub fn viewport(&self) -> Rect {
        Rect::from_center_size(self.center, self.size)
    }

    /// Whether some of `page` is in the viewport; never if it is left out.
    pub fn shows(&self, page: usize) -> bool {
        let still = Drawn::still(self.center);
        self.shows_from(page, still, still)
    }

    /// Whether some of `page` is in the viewport anywhere as it is drawn
    /// from `drawn` back to `trail`. In between, the viewport reaches no
    /// further than at the two ends, as its centre moves evenly and its
    /// size changes by the same factor over each step of the way.
    pub fn shows_from(&self, page: usize, drawn: Drawn, trail: Drawn) -> bool {
        self.laid_out(page) && self.shows_rect_from(self.page_rect(page), drawn, trail)
    }

    /// Whether some of `r`, in world units, is in the viewport anywhere
    /// as it is drawn from `drawn` back to `trail`.
    pub fn shows_rect_from(&self, r: Rect, drawn: Drawn, trail: Drawn) -> bool {
        let [a, b] = [drawn, trail].map(|d| Rect::from_center_size(d.center, self.size / d.scale));
        r.max.cmpge(a.min.min(b.min)).all() && r.min.cmple(a.max.max(b.max)).all()
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.center *= zoom / self.zoom;
        self.zoom = zoom;
        self.clamp();
    }

    /// Zooms by `factor`, keeping what is at world position `w` where it
    /// is on screen, as far as that keeps the document on it.
    pub fn zoom_about(&mut self, factor: f32, w: Vec2) {
        let off = w - self.center;
        let zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.center = w * (zoom / self.zoom) - off;
        self.zoom = zoom;
        self.clamp();
    }

    /// The zoom at which `width` points fit across the screen, and
    /// `height` points down it if given.
    fn zoom_to_fit(&self, width: f32, height: Option<f32>) -> f32 {
        let room = self.size - 2.0 * PAGE_GAP;
        let z = room.x / width.max(1.0);
        height.map_or(z, |h| z.min(room.y / h.max(1.0)))
    }

    /// Fits the width of `page`, centred across the screen; nothing for a
    /// page left out, or none.
    pub fn fit_width(&mut self, page: usize) {
        if !self.laid_out(page) {
            return;
        }
        self.set_zoom(self.zoom_to_fit(self.pages[page].size.x, None));
        self.center.x = self.page_rect(page).center().x;
        self.clamp();
    }

    /// Fits the width of the layout.
    pub fn fit_layout_width(&mut self) {
        self.set_zoom(self.zoom_to_fit(self.extent.x, None));
    }

    /// Fits all of `page` on screen; nothing for a page left out, or none.
    pub fn fit_page(&mut self, page: usize) {
        if !self.laid_out(page) {
            return;
        }
        let info = self.pages[page];
        self.set_zoom(self.zoom_to_fit(info.size.x, Some(info.size.y)));
        self.center = self.page_rect(page).center();
        self.clamp();
    }

    /// Fits the whole layout on screen.
    pub fn fit_layout(&mut self) {
        self.set_zoom(self.zoom_to_fit(self.extent.x, Some(self.extent.y)));
        self.center = Vec2::new(0.0, -self.extent.y * self.zoom / 2.0);
        self.clamp();
    }

    pub fn scroll(&mut self, by: Vec2) {
        self.center += by;
        self.clamp();
    }

    /// Keeps some of the document on screen.
    fn clamp(&mut self) {
        if self.is_empty() {
            return;
        }
        let bottom = -self.extent.y * self.zoom;
        let half = self.size / 2.0;
        let gap = PAGE_GAP * self.zoom;
        let hi = gap - half.y;
        let lo = (bottom - gap + half.y).min(hi);
        self.center.y = self.center.y.clamp(lo, hi);
        let w = self.extent.x * self.zoom / 2.0;
        let slack = (w - half.x + gap).max(0.0);
        self.center.x = self.center.x.clamp(-slack, slack);
    }

    /// Scrolls the minimum needed for `r` (in world units) to be at least
    /// `margin` inside the viewport, or where it is the larger, to fill
    /// the viewport.
    pub fn ensure_visible(&mut self, r: Rect, margin: f32) {
        let view = self.viewport();
        // How far the viewport moves along an axis, from `lo..hi`, for
        // `a..b` to be shown.
        let by = |lo: f32, hi: f32, a: f32, b: f32| {
            let m = margin.min((hi - lo - (b - a)) / 2.0).max(0.0);
            let (a, b) = (a - m, b + m);
            if b - a <= hi - lo {
                (b - hi).max(0.0) + (a - lo).min(0.0)
            } else {
                // The larger fills it, moved as little as that takes, so
                // that as it moves it is followed, rather than shown from
                // each end in turn.
                (b - hi).min(0.0) + (a - lo).max(0.0)
            }
        };
        self.center.x += by(view.min.x, view.max.x, r.min.x, r.max.x);
        self.center.y += by(view.min.y, view.max.y, r.min.y, r.max.y);
        self.clamp();
    }

    /// Places world y `y` at fraction `f` of the viewport height from the top.
    pub fn place(&mut self, y: f32, f: f32) {
        self.center.y = y - self.size.y * (0.5 - f);
        self.clamp();
    }

    pub fn page_top(&self, page: usize) -> f32 {
        self.page_rect(page).max.y
    }

    /// Puts the top of `page` at the top of the viewport, and scrolls
    /// sideways as little as needed to show its width, or as much of it
    /// as fits; nothing for a page left out, or none.
    pub fn show_page(&mut self, page: usize) {
        if !self.laid_out(page) {
            return;
        }
        let r = self.page_rect(page);
        // With the gap beside it, as much of that as fits.
        let gap = (PAGE_GAP * self.zoom).min((self.size.x - r.width()) / 2.0).max(0.0);
        let (lo, hi) = (r.min.x - gap, r.max.x + gap);
        let view = self.viewport();
        self.center.x += if hi - lo <= self.size.x {
            (hi - view.max.x).max(0.0) + (lo - view.min.x).min(0.0)
        } else {
            // Wider than the viewport, the page fills it.
            (lo - view.min.x).max(0.0) + (hi - view.max.x).min(0.0)
        };
        self.place(self.page_top(page), 0.0);
    }

    /// The page nearest to the centre of the viewport.
    pub fn current_page(&self) -> usize {
        self.from_world(self.center).map_or(0, |(p, _)| p)
    }
}

/// A row of pages laid out: its top and bottom, in points from the top
/// of the layout, and its pages, left to right.
#[derive(Clone)]
struct Row {
    top: f32,
    bottom: f32,
    pages: Vec<usize>,
}

/// Spans `0..n`, one after another without overlapping, nearest to a
/// point first, and how far each is as `away` gives it: out either way
/// from `split`, the first not wholly before the point.
fn outwards(n: usize, split: usize, away: impl Fn(usize) -> f32) -> impl Iterator<Item = (usize, f32)> {
    let (mut before, mut after) = (split, split);
    std::iter::from_fn(move || {
        let back = before.checked_sub(1).map(|i| (i, away(i)));
        let on = (after < n).then(|| (after, away(after)));
        let next = match (back, on) {
            (Some(b), Some(a)) if b.1 < a.1 => b,
            (_, Some(a)) => a,
            (b, None) => b?,
        };
        if next.0 < split { before -= 1 } else { after += 1 }
        Some(next)
    })
}

/// How the viewport is drawn: centred on a world position, at a scale
/// to the view's zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drawn {
    pub center: Vec2,
    pub scale: f32,
}

impl Drawn {
    /// Drawn as the view is, centred on `center`.
    pub fn still(center: Vec2) -> Drawn {
        Drawn { center, scale: 1.0 }
    }

    /// `t` of the way to `to`, the scale changing by the same factor
    /// over each step of the way, as a glide's does.
    pub fn lerp(self, to: Drawn, t: f32) -> Drawn {
        Drawn { center: self.center + (to.center - self.center) * t, scale: self.scale * (to.scale / self.scale).powf(t) }
    }
}

/// Where the viewport is drawn: it glides to where the view is and to
/// its zoom rather than jumping there, so that scrolling and zooming are
/// smooth.
#[derive(Default)]
pub struct Glide {
    /// How far the centre drawn is from the view's, the scale drawn at,
    /// and the centre, zoom, size and layout of the view it was drawn
    /// for; none before the first frame. The offset is kept apart from
    /// the centre, which far down a long document is too coarse to hold
    /// it to a quarter of a pixel.
    shown: Option<(Vec2, f32, Vec2, f32, Vec2, u64)>,
    /// How the viewport was drawn as the shutter opened this frame.
    trail: Option<Drawn>,
    /// Whether the next step goes all the way to the view.
    keeps_up: bool,
}

impl Glide {
    /// Moves the viewport drawn `dt` seconds on towards `view` and returns
    /// it. A change of size or layout lands at once, as the centre drawn
    /// would mean another place. A glide starts at most twice or half the
    /// zoom away, and at most a screen away, less where drawn smaller, so
    /// that the viewport drawn reaches at most a screen past the view's,
    /// as far as pages are rendered ahead of it: every page it passes is
    /// rendered or being rendered.
    pub fn step(&mut self, view: &View, dt: f32) -> Drawn {
        let decay = (-dt / GLIDE_TIME).exp();
        let (from, off, scale) = match self.shown {
            Some((off, scale, center, zoom, size, layouts)) if size == view.size && layouts == view.layouts => {
                // The centre drawn, in world positions at the view's zoom.
                let ratio = view.zoom / zoom;
                let from_scale = (scale / ratio).clamp(0.5, 2.0);
                // Drawn at half the zoom, half a screen away already reaches a
                // screen and a half from the centre.
                let reach = view.size * (1.5 - 0.5 / from_scale).min(1.0);
                let from = (off * ratio + (center * ratio - view.center)).clamp(-reach, reach);
                let (off, scale) = (from * decay, from_scale.powf(decay));
                let near = off.abs().max_element().max((scale - 1.0).abs() * view.size.max_element());
                let landed = near < GLIDE_LANDS || self.keeps_up;
                ((from, from_scale), if landed { Vec2::ZERO } else { off }, if landed { 1.0 } else { scale })
            }
            _ => ((Vec2::ZERO, 1.0), Vec2::ZERO, 1.0),
        };
        self.shown = Some((off, scale, view.center, view.zoom, view.size, view.layouts));
        self.keeps_up = false;
        let drawn = Drawn { center: view.center + off, scale };
        let from = Drawn { center: view.center + from.0, scale: from.1 };
        self.trail = Some(drawn).filter(|&d| d != from).map(|d| d.lerp(from, SHUTTER));
        drawn
    }

    /// Lands at once where the view is, as on the first frame.
    pub fn land(&mut self) {
        *self = Glide::default();
    }

    /// Goes all the way to the view on the next step, blurred on the way
    /// as a glide is, so that what the fingers scroll is not behind them.
    pub fn keep_up(&mut self) {
        self.keeps_up = true;
    }

    /// How the viewport last drawn was drawn as the shutter opened, from
    /// where to blur what moves with the pages to it.
    pub fn trail(&self, drawn: Drawn) -> Drawn {
        self.trail.unwrap_or(drawn)
    }

    /// Whether the viewport drawn is not yet the view's, or was blurred
    /// as it landed, so that a sharp frame follows.
    pub fn moving(&self, view: &View) -> bool {
        self.trail.is_some()
            || self.shown.is_some_and(|(off, scale, center, zoom, ..)| {
                off != Vec2::ZERO || scale != 1.0 || center != view.center || zoom != view.zoom
            })
    }
}

/// Where pages are drawn as they go to a new layout: each glides from
/// where it was on screen to where it goes, as the viewport glides when
/// scrolled, so that it is seen to move. Pages newly laid out are drawn
/// where they go at once, and those left out are no longer drawn.
#[derive(Default)]
pub struct PageGlide {
    /// How far each page is drawn from where the view puts it, in world
    /// units, and how far it was as the shutter opened this frame; empty
    /// while none moves.
    off: Vec<Vec2>,
    trail: Vec<Vec2>,
    /// The layout of the view drawn last frame, where it put the pages,
    /// the zoom and how the viewport was drawn; none before the first
    /// frame.
    shown: Option<(u64, Vec<Option<Vec2>>, f32, Drawn)>,
}

impl PageGlide {
    /// Moves the pages drawn `dt` seconds on towards where `view` puts
    /// them, with the viewport drawn as `drawn`. A new layout starts each
    /// page where it was drawn last frame, at most a screen away, as a
    /// glide of the viewport starts.
    pub fn step(&mut self, view: &View, drawn: Drawn, dt: f32) {
        // Where the top middle of a page at `at` is on screen.
        let on_screen = |at: Vec2, zoom: f32, off: Vec2, d: Drawn| {
            (Vec2::new(at.x, -at.y) * zoom + off - d.center) * d.scale
        };
        self.shown = match self.shown.take() {
            Some((layouts, at, zoom, before)) if layouts != view.layouts => {
                let off = (0..view.pages.len()).map(|page| match (at.get(page).copied().flatten(), view.at[page]) {
                    (Some(was), Some(is)) => {
                        let was = on_screen(was, zoom, self.offset(page, 0.0), before);
                        ((was - on_screen(is, view.zoom, Vec2::ZERO, drawn)) / drawn.scale).clamp(-view.size, view.size)
                    }
                    _ => Vec2::ZERO,
                });
                self.off = off.collect();
                Some((view.layouts, view.at.clone(), view.zoom, drawn))
            }
            Some((layouts, at, zoom, _)) => {
                // In world units, which scale with the zoom.
                self.off.iter_mut().for_each(|o| *o *= view.zoom / zoom);
                Some((layouts, at, view.zoom, drawn))
            }
            None => Some((view.layouts, view.at.clone(), view.zoom, drawn)),
        };
        let from = std::mem::take(&mut self.off);
        let decay = (-dt / GLIDE_TIME).exp();
        if from.iter().any(|&f| (f * decay).abs().max_element() >= GLIDE_LANDS) {
            self.off = from.iter().map(|&f| f * decay).collect();
        }
        // Blurred back the way it came, also as it lands.
        self.trail = from.iter().enumerate().map(|(page, &f)| self.offset(page, 0.0).lerp(f, SHUTTER)).collect();
        if self.trail.iter().all(|&t| t == Vec2::ZERO) {
            self.trail.clear();
        }
    }

    /// How far `page` is drawn from where the view puts it, in world units,
    /// `t` of the way back along this frame's blur.
    pub fn offset(&self, page: usize, t: f32) -> Vec2 {
        let off = self.off.get(page).copied().unwrap_or_default();
        off.lerp(self.trail.get(page).copied().unwrap_or(off), t)
    }

    /// How far a page moves at most along this frame's blur, in world units.
    pub fn span(&self) -> f32 {
        let moves = self.trail.iter().enumerate().map(|(page, &t)| (t - self.offset(page, 0.0)).length());
        moves.fold(0.0, f32::max)
    }

    /// How far a page is drawn at most from where the view puts it, either
    /// way, in world units.
    pub fn reach(&self) -> f32 {
        self.off.iter().chain(&self.trail).map(|o| o.abs().max_element()).fold(0.0, f32::max)
    }

    /// Whether a page is not yet where the view puts it, was blurred as it
    /// landed, so that a sharp frame follows, or is yet to start for a new
    /// layout.
    pub fn moving(&self, view: &View) -> bool {
        !self.off.is_empty() || !self.trail.is_empty() || self.shown.as_ref().is_some_and(|s| s.0 != view.layouts)
    }
}

/// The trail the cursor leaves: the cursor goes where it goes at once,
/// and a trail from where it was shrinks into it as the view glides, so
/// that where it went can be seen.
#[derive(Default)]
pub struct CursorTrail {
    /// How far each corner of the end of the trail is from the cursor's,
    /// and the cursor's corners and the zoom, size and layout of the view
    /// it was drawn for; none while no cursor is shown.
    shown: Option<(Corners, Corners, f32, Vec2, u64)>,
    /// Whether a trail was drawn this frame.
    trailed: bool,
}

impl CursorTrail {
    /// Moves the end of the trail `dt` seconds on towards `cursor`, in
    /// world positions, and returns where it was drawn from this frame,
    /// so that the trail first reaches back to where the cursor was; none
    /// once it is in the cursor. A cursor shown again, or a change of
    /// zoom, size or layout, leaves no trail, and a trail reaches at most a screen
    /// back, as far as a glide of the view starts.
    pub fn step(&mut self, view: &View, cursor: Option<[Vec2; 4]>, dt: f32) -> Option<[Vec2; 4]> {
        let Some(to) = cursor else {
            self.shown = None;
            self.trailed = false;
            return None;
        };
        let from = match self.shown {
            Some((off, at, zoom, size, layouts)) if zoom == view.zoom && size == view.size && layouts == view.layouts => {
                std::array::from_fn(|i| (off[i] + (at[i] - to[i])).clamp(-view.size, view.size))
            }
            _ => [Vec2::ZERO; 4],
        };
        let mut off = from.map(|f| f * (-dt / GLIDE_TIME).exp());
        if off.iter().all(|o| o.abs().max_element() < GLIDE_LANDS) {
            off = [Vec2::ZERO; 4];
        }
        self.shown = Some((off, to, view.zoom, view.size, view.layouts));
        self.trailed = from != [Vec2::ZERO; 4];
        self.trailed.then(|| std::array::from_fn(|i| to[i] + from[i]))
    }

    /// Whether a trail is left behind `cursor`, or was drawn as it went
    /// into the cursor, so that a frame without it follows.
    pub fn moving(&self, cursor: Option<[Vec2; 4]>) -> bool {
        self.trailed || self.shown.is_some_and(|(off, at, ..)| off != [Vec2::ZERO; 4] || Some(at) != cursor)
    }
}

/// Seconds the cursor stays shown after a key or a move before it blinks,
/// then is hidden, then shown, as with Vim's default 'guicursor'.
const BLINK_WAIT: f64 = 0.7;
const BLINK_OFF: f64 = 0.4;
const BLINK_ON: f64 = 0.25;
/// Seconds at the start of each time hidden or shown that the cursor
/// fades out or in.
const BLINK_FADE: f64 = 0.1;
/// Seconds after a key or a move that the cursor stops blinking, once
/// next shown in full, and stays shown, as GTK's, so that the viewer
/// sleeps again.
const BLINK_TIMEOUT: f64 = 10.0;

/// When the cursor blinks, from the time of the last key or move.
#[derive(Default)]
pub struct Blink {
    /// When it was last reset, and the cursor's corners then.
    since: f64,
    at: Option<[Vec2; 4]>,
}

impl Blink {
    /// Shows the cursor from `now` on for a while, as after a key.
    pub fn reset(&mut self, now: f64) {
        self.since = now;
    }

    /// How opaque `cursor`, in world positions, is at `now`, from 0 to 1,
    /// and in how many seconds that changes, if it does: 0 as it fades,
    /// never while no cursor is shown. A cursor moved, or shown again,
    /// starts over.
    pub fn step(&mut self, cursor: Option<[Vec2; 4]>, now: f64) -> (f32, Option<f64>) {
        if cursor != self.at {
            self.at = cursor;
            self.since = now;
        }
        if cursor.is_none() {
            return (1.0, None);
        }
        let t = now - self.since - BLINK_WAIT;
        if t < 0.0 {
            return (1.0, Some(-t));
        }
        let cycle = BLINK_OFF + BLINK_ON;
        // Ends once shown in full after the timeout, rather than hidden or
        // fading.
        let late = BLINK_TIMEOUT - BLINK_WAIT;
        let stop = late + (BLINK_OFF + BLINK_FADE - late % cycle).max(0.0);
        if t >= stop {
            return (1.0, None);
        }
        let phase = t % cycle;
        // Eased at both ends.
        let ease = |x: f64| (x * x * (3.0 - 2.0 * x)) as f32;
        let (opacity, next) = if phase < BLINK_FADE {
            (1.0 - ease(phase / BLINK_FADE), 0.0)
        } else if phase < BLINK_OFF {
            (0.0, BLINK_OFF - phase)
        } else if phase < BLINK_OFF + BLINK_FADE {
            (ease((phase - BLINK_OFF) / BLINK_FADE), 0.0)
        } else {
            (1.0, cycle - phase)
        };
        (opacity, Some(next.min(stop - t)))
    }
}

/// Seconds for what a touchpad let go of to lose all but 1/e of its
/// speed: as UIKit slows what is scrolled, to 0.998 of it each
/// millisecond.
const FLING_TIME: f32 = 0.5;
/// How many times as far as the fingers go a window scrolls, by how fast
/// they go, as macOS scrolls it: just as far up to `GAIN_FROM` logical
/// pixels a second, where a line is put by hand, and from there on by
/// the power `GAIN_POWER` of how many times as fast, up to `GAIN_MOST`
/// times, so that a flick crosses pages. libinput leaves two fingers as
/// they go.
const GAIN_FROM: f32 = 100.0;
const GAIN_POWER: f32 = 1.2;
const GAIN_MOST: f32 = 100.0;
/// How far the fingers go before the way they scroll is told, in logical
/// pixels, and how many times as far one way as the other keeps them to
/// it.
const WAY_TOLD: f32 = 10.0;
const WAY_SLOPE: f32 = 2.0;
/// Seconds of scrolling before the fingers lift that the speed is taken
/// from; lifted after resting longer, they leave it still.
const FLING_SAMPLE: f64 = 0.1;
/// Seconds after the fingers last went that they may be seen to lift
/// though they went until then, as the lift comes a scan of the touchpad
/// after, and in a frame after that.
const FLING_LIFT: f64 = 1.0 / 30.0;
/// The least speed that goes on once let go, and the speed it ends at,
/// in logical pixels a second.
const FLING_STARTS: f32 = 100.0;
const FLING_ENDS: f32 = 15.0;

const FINGERS: Gain = Gain { from: GAIN_FROM, power: GAIN_POWER, most: GAIN_MOST };

/// How many times as far as what scrolls or zooms a window went the
/// window goes, by how fast it went: just as far up to the speed `from`,
/// and from there on by the power `power` of how many times as fast, up
/// to `most` times.
pub struct Gain {
    pub from: f32,
    pub power: f32,
    pub most: f32,
}

impl Gain {
    pub fn at(&self, speed: f32) -> f32 {
        (speed / self.from).powf(self.power).clamp(1.0, self.most)
    }
}

/// How fast fingers or a wheel go: when they last went, and how long
/// the frame they went in took, in seconds, as told from when they went
/// before it; and how far they went of late and in how long, in seconds,
/// each frame counting for half as much every so long after it: their
/// speed is the one over the other. It is evened out so from
/// frame to frame, in which now one and now two of their moves come, as
/// how far they went over how long that took, rather than as the speeds
/// of the frames, which come out faster than they went where moves come
/// in some frames and not others, as at a frame rate above a touchpad's.
#[derive(Default)]
pub struct Pace(Option<(f64, f32, f32, f32)>);

impl Pace {
    /// Their speed a second as they went `far` in all in the frame at
    /// `now`, taken to have gone so in `alone` seconds where they had
    /// not gone before, a frame counting for half as much every `half`
    /// seconds after it: the longer, the more evenly what comes less
    /// often than frames is told, and the later a change of speed.
    pub fn went(&mut self, far: f32, now: f64, alone: f32, half: f32) -> f32 {
        let (frame, far, long) = match self.0 {
            Some((last, ..)) if now <= last => return self.speed(),
            // Since the frame before.
            Some((last, _, far_before, long)) if now - last <= FLING_SAMPLE => {
                let dt = (now - last) as f32;
                let kept = 0.5f32.powf(dt / half);
                (dt, far_before * kept + far, long * kept + dt)
            }
            // After a frame that long, which stalled as they went, or as
            // they rested, no faster than they went since, rather than
            // all that in a frame; as sure of that as of what counts for
            // half.
            Some((last, ..)) => {
                let dt = (now - last) as f32;
                (dt, far / dt * half, half)
            }
            None => (alone, far, alone),
        };
        self.0 = Some((now, frame, far, long));
        self.speed()
    }

    fn speed(&self) -> f32 {
        self.0.map_or(0.0, |p| p.2 / p.3)
    }
}

/// What a window scrolled by two fingers on a touchpad does as they
/// lift: it goes on at the speed they left it at, which dies down, as
/// what is thrown does, since on Wayland nothing else makes it so.
#[derive(Default)]
pub struct Fling {
    /// When the fingers scrolled the window of this id of late, and by
    /// how far, in logical pixels.
    window: u64,
    scrolled: Vec<(f64, Vec2)>,
    /// The speed it was let go at, in logical pixels a second, when, and
    /// when it was last moved; none unless going on.
    coast: Option<(Vec2, f64, f64)>,
    /// How far the fingers have gone across and down since they came
    /// down, either way, and the ways they are kept to, 1 for each of
    /// across and down that they are, once that is told.
    gone: Vec2,
    ways: Option<Vec2>,
    /// How fast the fingers go.
    pace: Pace,
}

impl Fling {
    /// How many times as far as the fingers went a window scrolls, as
    /// they went `by` in all in the frame at `now`: more the faster they
    /// go.
    pub fn gain(&mut self, by: Vec2, now: f64) -> f32 {
        FINGERS.at(self.pace.went(by.length(), now, 1.0 / 60.0, 1.0 / 60.0))
    }

    /// What of `by`, which the fingers went, scrolls: once they have gone
    /// far enough to tell, only across or only down if at least twice as
    /// far that way as the other, as macOS keeps a scroll down a page
    /// from drifting sideways, until they lift; `begins` as they come
    /// down.
    pub fn kept(&mut self, by: Vec2, begins: bool) -> Vec2 {
        if begins {
            (self.gone, self.ways) = (Vec2::ZERO, None);
        }
        self.gone += by.abs();
        let gone = self.gone;
        if self.ways.is_none() && gone.length() >= WAY_TOLD {
            let ways = Vec2::new(f32::from(gone.x * WAY_SLOPE > gone.y), f32::from(gone.y * WAY_SLOPE > gone.x));
            self.ways = Some(ways);
        }
        by * self.ways.unwrap_or(Vec2::ONE)
    }

    /// The fingers scrolled `window` by `by` at `now`, which ends what
    /// went on.
    pub fn scrolled(&mut self, window: u64, by: Vec2, now: f64) {
        self.coast = None;
        self.scrolled.retain(|s| self.window == window && now - s.0 <= FLING_SAMPLE);
        self.window = window;
        self.scrolled.push((now, by));
    }

    /// The fingers lifted at `now`: the window goes on at the speed they
    /// scrolled it at of late, if at any to speak of.
    pub fn let_go(&mut self, now: f64) {
        let mut scrolled = std::mem::take(&mut self.scrolled);
        let frame = self.pace.0.map_or(1.0 / 60.0, |p| p.1);
        (self.gone, self.ways, self.pace) = (Vec2::ZERO, None, Pace::default());
        scrolled.retain(|s| now - s.0 <= FLING_SAMPLE);
        let (Some(first), Some(last)) = (scrolled.first(), scrolled.last()) else { return };
        let span = (last.0 - first.0) as f32;
        // How long they rested before they lifted, which slows it as it
        // would have slowed them.
        let rested = (now - FLING_LIFT - last.0).max(0.0) as f32;
        // How far it went after the first time, over the time that took;
        // all at one time, over the frame the fingers last went in, as
        // long as the gain was told it took, or one of 60 a second.
        let speed = match span > 0.0 {
            true => scrolled.iter().filter(|s| s.0 > first.0).map(|s| s.1).sum::<Vec2>() / (span + rested),
            false => scrolled.iter().map(|s| s.1).sum::<Vec2>() / (frame + rested),
        };
        if speed.length() >= FLING_STARTS {
            self.coast = Some((speed, now, now));
        }
    }

    /// Ends what goes on, and forgets what the fingers did.
    pub fn stop(&mut self) {
        *self = Fling::default();
    }

    /// The window that goes on and how far it goes from where it was
    /// last moved to where it is at `now`, in logical pixels, if any does.
    pub fn step(&mut self, now: f64) -> Option<(u64, Vec2)> {
        let (speed, since, last) = self.coast?;
        let left = |t: f64| (-((t - since) as f32) / FLING_TIME).exp();
        let by = speed * FLING_TIME * (left(last) - left(now));
        self.coast = (speed.length() * left(now) >= FLING_ENDS).then_some((speed, since, now));
        Some((self.window, by))
    }

    /// Whether a window goes on, to be moved again next frame.
    pub fn moving(&self) -> bool {
        self.coast.is_some()
    }
}

/// Seconds a shake lasts, as it dies down.
const SHAKE_TIME: f64 = 0.3;
/// How far a shake first goes either way, in logical pixels.
const SHAKE_WIDTH: f32 = 8.0;
/// Times a shake goes back and forth.
const SHAKE_SWINGS: f64 = 3.0;

/// Shakes the pages from side to side when a key is refused or an error
/// comes, as a login box shakes its head at a wrong password, rather
/// than ring a bell.
#[derive(Default)]
pub struct Shake {
    since: Option<f64>,
}

impl Shake {
    /// Starts over from `now`, unless the shake is in its first swing, so
    /// that a key held against an edge, which repeats faster than that,
    /// shakes the pages both ways rather than jerk them aside each time.
    pub fn start(&mut self, now: f64) {
        let swing = SHAKE_TIME / SHAKE_SWINGS;
        if !self.since.is_some_and(|since| (0.0..swing).contains(&(now - since))) {
            self.since = Some(now);
        }
    }

    /// How far right of where they are the pages are drawn at `now`, in
    /// logical pixels; none once the shake is over.
    pub fn step(&mut self, now: f64) -> Option<f32> {
        let t = (now - self.since?) / SHAKE_TIME;
        if !(0.0..1.0).contains(&t) {
            self.since = None;
            return None;
        }
        let swing = (t * SHAKE_SWINGS * std::f64::consts::TAU).sin();
        Some(SHAKE_WIDTH * ((1.0 - t) * (1.0 - t) * swing) as f32)
    }

    /// Whether the pages are shaking, or are yet to be drawn still after a
    /// shake.
    pub fn moving(&self) -> bool {
        self.since.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_let_go_goes_on_at_its_speed_which_dies_down() {
        let mut f = Fling::default();
        // 600 pixels a second down, at 60 frames a second.
        for k in 0..6 {
            f.scrolled(7, Vec2::new(0.0, -10.0), k as f64 / 60.0);
            assert!(!f.moving() && f.step(k as f64 / 60.0).is_none());
        }
        let t = 5.0 / 60.0;
        f.let_go(t);
        // Lifted again, as each way it scrolls may say so, it still goes on.
        f.let_go(t);
        let mut steps = Vec::new();
        let mut now = t;
        while f.moving() {
            now += 1.0 / 60.0;
            let (window, by) = f.step(now).unwrap();
            assert_eq!(window, 7);
            steps.push(by.y);
        }
        // Each step shorter than the one before, from as far as a frame of
        // the fingers went, less what it slowed by, to nearly nothing.
        assert!(steps[0] < -9.0 && steps[0] > -10.0, "{steps:?}");
        assert!(steps.windows(2).all(|s| s[0] < s[1] && s[1] < 0.0), "{steps:?}");
        assert!(*steps.last().unwrap() > -FLING_ENDS / 60.0 * 1.1);
        // In all, as far as its speed goes in the time it takes to die down.
        let all: f32 = steps.iter().sum();
        assert!((all + 600.0 * FLING_TIME).abs() < FLING_ENDS * FLING_TIME + 0.1, "{all}");
        assert!(f.step(now + 1.0).is_none());
    }

    #[test]
    fn fingers_scroll_further_the_faster_they_go() {
        let mut f = Fling::default();
        // At `speed` logical pixels a second for half a second, at 120
        // frames a second: how many times as far it scrolls at the end.
        let mut at = |speed: f32, from: f64| {
            let gains: Vec<f32> = (0..60).map(|k| f.gain(Vec2::new(0.0, -speed / 120.0), from + k as f64 / 120.0)).collect();
            gains[59]
        };
        // As far as they go while slow, as a line is put by hand.
        assert_eq!((at(50.0, 0.0), at(GAIN_FROM, 10.0)), (1.0, 1.0));
        // Further the faster, up to the most.
        let (twice, eight) = (at(2.0 * GAIN_FROM, 20.0), at(8.0 * GAIN_FROM, 30.0));
        assert!((twice - 2f32.powf(GAIN_POWER)).abs() < 1e-3 && twice < eight && eight < GAIN_MOST, "{twice} {eight}");
        assert_eq!(at(1e6, 40.0), GAIN_MOST);
        // A move again in the same frame goes as far as the one before,
        // and the speed is told anew once the fingers have lifted, even
        // as they come down again at once.
        let t = 40.0 + 59.0 / 120.0;
        assert_eq!(f.gain(Vec2::new(0.0, -1.0), t), GAIN_MOST);
        f.let_go(t);
        assert_eq!(f.gain(Vec2::new(0.0, -1.0), t + 1.0 / 120.0), 1.0);
    }

    #[test]
    fn a_wheel_is_told_to_turn_evenly_though_its_lines_come_in_frames() {
        // Turned `lines` a second, seen in `frames` a second: the least
        // and most of how fast it is told to turn, once under way, each
        // frame counting for half as much every `half` seconds.
        let told = |lines: f64, frames: f64, half: f32| {
            let mut p = Pace::default();
            let (mut least, mut most) = (f32::MAX, 0f32);
            for k in 0..60 {
                let now = (((1.0 + k as f64 / lines) * frames).ceil()) / frames;
                let speed = p.went(1.0, now, 0.2, half);
                if k >= 30 {
                    (least, most) = (least.min(speed), most.max(speed));
                }
            }
            (least, most)
        };
        for (lines, frames) in [(12.0, 60.0), (25.0, 60.0), (35.0, 60.0), (25.0, 144.0)] {
            let (least, most) = told(lines, frames, 0.05);
            let lines = lines as f32;
            assert!(least > lines * 0.85 && most < lines * 1.15, "{lines} {frames}: {least} {most}");
        }
        // Over a frame, as fingers are, it is not.
        let (least, most) = told(25.0, 60.0, 1.0 / 60.0);
        assert!(least < 25.0 * 0.85 && most > 25.0 * 1.15, "{least} {most}");
    }

    #[test]
    fn fingers_scroll_as_far_at_any_frame_rate() {
        // Fingers going 1000 logical pixels a second, moved as a touchpad
        // `scans` them a second, in `frames` a second: how many times as
        // far they scroll once under way.
        let scrolled = |scans: f64, frames: f64| {
            let mut f = Fling::default();
            let (mut went, mut scrolled) = (0.0, 0.0);
            let scan = |t: f64| (t * scans).floor() as f32;
            for k in 1..(frames / 2.0) as usize {
                let now = (k as f64 + 0.01) / frames;
                let by = (scan(now) - scan(now - 1.0 / frames)) * 1000.0 / scans as f32;
                if by > 0.0 {
                    let gain = f.gain(Vec2::new(0.0, by), now);
                    if now > 0.25 {
                        (went, scrolled) = (went + by, scrolled + by * gain);
                    }
                }
            }
            scrolled / went
        };
        // As far as at that speed, within the little that a frame of more
        // moves than others goes further by.
        let gain = (1000.0 / GAIN_FROM).powf(GAIN_POWER);
        for (scans, frames) in [(90.0, 60.0), (125.0, 60.0), (90.0, 144.0), (125.0, 144.0), (45.0, 60.0)] {
            let times = scrolled(scans, frames) / gain;
            assert!((times - 1.0).abs() < 0.05, "{scans} {frames}: {times}");
        }
    }

    /// The speed a window let go of goes on at, in logical pixels a second.
    fn thrown(f: &Fling) -> f32 {
        f.coast.map_or(0.0, |c| c.0.length())
    }

    #[test]
    fn a_long_frame_scrolls_as_fast_as_the_fingers_went() {
        // 500 logical pixels a second down, at 60 frames a second, and on
        // so in a frame that stalled for 0.15 s, lifted in it or not.
        for lift in [false, true] {
            let mut f = Fling::default();
            let by = Vec2::new(0.0, -500.0 / 60.0);
            let mut gain = 0.0;
            for k in 0..12 {
                gain = f.gain(by, k as f64 / 60.0);
                f.scrolled(7, by * gain, k as f64 / 60.0);
            }
            let t = 11.0 / 60.0 + 0.15;
            let long = f.gain(by * 0.15 * 60.0, t);
            assert!((long / gain - 1.0).abs() < 0.05, "{gain} {long}");
            f.scrolled(7, by * 0.15 * 60.0 * long, t);
            if lift {
                f.let_go(t);
                assert!((thrown(&f) / (500.0 * gain) - 1.0).abs() < 0.05, "{gain} {}", thrown(&f));
            }
        }
    }

    #[test]
    fn a_window_let_go_after_the_fingers_rest_goes_on_slower() {
        // 600 logical pixels a second down, at 60 frames a second, lifted
        // `rest` seconds after the fingers last went.
        let after = |rest: f64| {
            let mut f = Fling::default();
            for k in 0..20 {
                f.scrolled(7, Vec2::new(0.0, -10.0), k as f64 / 60.0);
            }
            f.let_go(19.0 / 60.0 + rest);
            thrown(&f)
        };
        // Lifted as they went, though seen a frame or two late, at that
        // speed.
        for rest in [0.0, 1.0 / 60.0, 2.0 / 60.0] {
            assert!((after(rest) - 600.0).abs() < 0.1, "{rest} {}", after(rest));
        }
        // Slower the longer they rested, up to as long as the speed is
        // taken from, after which it stays.
        let speeds = [0.045, 0.065, 0.085].map(after);
        assert!(speeds[0] < 600.0 * 0.9 && speeds[1] < speeds[0] && speeds[2] < speeds[1], "{speeds:?}");
        assert!(speeds[2] < 600.0 / 3.0, "{speeds:?}");
        assert_eq!(after(FLING_SAMPLE + 0.01), 0.0);
    }

    #[test]
    fn fingers_going_mostly_one_way_scroll_only_that_way() {
        let mut f = Fling::default();
        let v = Vec2::new;
        // Either way until they have gone far enough to tell, then down
        // only, however they go on.
        assert_eq!(f.kept(v(1.0, -4.0), true), v(1.0, -4.0));
        assert_eq!(f.kept(v(1.0, -8.0), false), v(0.0, -8.0));
        assert_eq!(f.kept(v(9.0, 0.0), false), v(0.0, 0.0));
        // Until they lift, or come down again.
        f.let_go(0.0);
        assert_eq!(f.kept(v(12.0, 1.0), false), v(12.0, 0.0));
        assert_eq!(f.kept(v(12.0, 1.0), true), v(12.0, 0.0));
        // Between the two, both ways.
        assert_eq!(f.kept(v(8.0, -8.0), true), v(8.0, -8.0));
        assert_eq!(f.kept(v(0.0, -80.0), false), v(0.0, -80.0));
        // Down a little and back up, drifting a quarter as far across, up
        // and down only: told by how far they went each way, rather than
        // by how far they are from where they came down, which going back
        // takes from down but not from across.
        f.kept(v(0.5, -2.0), true);
        for k in 1..12 {
            f.kept(v(0.5, if k < 4 { -2.0 } else { 2.0 }), false);
        }
        assert_eq!(f.kept(v(0.5, 2.0), false), v(0.0, 2.0));
    }

    #[test]
    fn a_window_let_go_still_or_slowly_stays() {
        let mut f = Fling::default();
        // The fingers rested before they lifted.
        f.scrolled(7, Vec2::new(0.0, -10.0), 0.0);
        f.scrolled(7, Vec2::new(0.0, -10.0), 0.016);
        f.let_go(0.5);
        assert!(!f.moving());
        // Too slow to throw it.
        f.scrolled(7, Vec2::new(0.0, -1.0), 1.0);
        f.scrolled(7, Vec2::new(0.0, -1.0), 1.016);
        f.let_go(1.02);
        assert!(!f.moving());
        // Scrolled again, or stopped, it no longer goes on, and what was
        // scrolled in another window is not this one's speed.
        f.scrolled(7, Vec2::new(0.0, -10.0), 2.0);
        f.scrolled(7, Vec2::new(0.0, -10.0), 2.016);
        f.let_go(2.016);
        assert!(f.moving());
        f.scrolled(7, Vec2::new(0.0, -10.0), 2.032);
        assert!(!f.moving());
        f.scrolled(7, Vec2::new(0.0, -10.0), 2.048);
        f.scrolled(8, Vec2::new(0.0, -0.1), 2.064);
        f.let_go(2.064);
        assert!(!f.moving());
        f.scrolled(8, Vec2::new(50.0, 0.0), 3.0);
        f.let_go(3.0);
        assert!(f.moving());
        f.stop();
        assert!(!f.moving() && f.step(3.1).is_none());
    }

    #[test]
    fn shakes_die_down_and_end() {
        let mut s = Shake::default();
        assert_eq!(s.step(0.0), None);
        s.start(1.0);
        let swings: Vec<f32> = (0..30).filter_map(|i| s.step(1.0 + i as f64 * 0.01)).collect();
        assert_eq!(swings.len(), 30);
        assert!(swings.iter().any(|&x| x > 2.0) && swings.iter().any(|&x| x < -2.0));
        assert!(swings.iter().all(|x| x.abs() <= SHAKE_WIDTH));
        // Each swing, of 0.1 s, less far than the one before.
        let far = |swing: usize| swings[swing * 10..][..10].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(far(0) > far(1) && far(1) > far(2), "{swings:?}");
        assert_eq!(s.step(1.0 + SHAKE_TIME), None);
        assert_eq!(s.step(1.0), None);
    }

    #[test]
    fn shakes_go_both_ways_as_a_key_repeats() {
        // Refused 25 times a second, as Sway repeats a key held, each
        // time at the next of 60 frames a second.
        let mut s = Shake::default();
        let mut key = 0.0;
        let mut swings = Vec::new();
        for frame in 0..60 {
            let now = frame as f64 / 60.0;
            if now >= key {
                s.start(now);
                key += 0.04;
            }
            swings.extend(s.step(now));
        }
        assert_eq!(swings.len(), 60);
        assert!(swings.iter().any(|&x| x > 2.0) && swings.iter().any(|&x| x < -2.0), "{swings:?}");
        // Once its first swing is over, a shake starts over.
        s.start(10.0);
        s.start(10.12);
        assert_eq!(s.step(10.12), Some(0.0));
    }

    fn view() -> View {
        let page = PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        View::new(vec![page; 3], Vec2::new(624.0, 400.0))
    }

    #[test]
    fn fits_width_and_starts_at_top() {
        let v = view();
        assert!((v.zoom - 1.0).abs() < 1e-6);
        assert!(v.viewport().max.y > v.page_top(0));
        assert_eq!(v.current_page(), 0);
    }

    /// As `view`, in a window three times as wide as a page and the gaps
    /// beside it, so at a zoom of 3.
    fn wide_view() -> View {
        let page = PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        View::new(vec![page; 3], Vec2::new(1824.0, 600.0))
    }

    #[test]
    fn opens_with_the_page_centred_at_any_zoom() {
        let v = wide_view();
        assert!((v.zoom - 3.0).abs() < 1e-6);
        let (page, view) = (v.page_rect(0), v.viewport());
        assert!((page.min.x - view.min.x - PAGE_GAP).abs() < 1e-3, "{page:?} {view:?}");
        assert!((view.max.x - page.max.x - PAGE_GAP).abs() < 1e-3, "{page:?} {view:?}");
        assert!((view.max.y - v.page_top(0) - PAGE_GAP * v.zoom).abs() < 1e-3);
    }

    #[test]
    fn world_round_trip() {
        let v = view();
        let p = Vec2::new(100.0, 300.0);
        let w = v.to_world(1, p);
        let (page, q) = v.from_world(w).unwrap();
        assert_eq!(page, 1);
        assert!((q - p).length() < 1e-3);
    }

    fn side_by_side() -> View {
        let mut v = view();
        v.set_layout(Layout::horizontal(3));
        v.show_page(0);
        v
    }

    #[test]
    fn pages_side_by_side_are_found_where_they_are() {
        let v = side_by_side();
        assert_eq!(v.page_rect(1).min.x - v.page_rect(0).max.x, PAGE_GAP);
        assert_eq!(v.page_top(2), v.page_top(0));
        let p = Vec2::new(100.0, 300.0);
        for page in 0..3 {
            assert_eq!(v.from_world(v.to_world(page, p)).map(|(page, _)| page), Some(page));
        }
        // Off the pages, the nearest page, at its nearest point.
        let below = v.to_world(2, Vec2::new(500.0, 900.0));
        assert_eq!(v.from_world(below), Some((2, Vec2::new(500.0, 800.0))));
    }

    #[test]
    fn the_page_found_is_the_nearest_laid_out() {
        // Pages of mixed sizes and origins, in layouts with gaps and pages
        // left out.
        let page = |i: usize| PageInfo {
            size: Vec2::new(300.0 + 97.0 * (i % 4) as f32, 400.0 + 131.0 * (i % 3) as f32),
            origin: Vec2::new(10.0 * i as f32, -5.0 * i as f32),
        };
        let mut v = View::new((0..9).map(page).collect(), Vec2::new(624.0, 400.0));
        let specs = ["1-9", "_ 9 | 1-3 _ 7 | | 8 _ 5", "4-2 6 | _ _ _ 1", "9-1"];
        let specs = specs.map(|s| Layout::parse(s, 9).unwrap());
        for layout in specs.into_iter().chain([Layout::columns(9, 4), Layout::vertical(9)]) {
            v.set_layout(layout);
            // On a grid around the layout, and between and at the corners of
            // pages, where several may be as near.
            let mut points = vec![];
            for x in -30..=30 {
                for y in -10..=50 {
                    points.push(Vec2::new(x as f32 * 41.0 + 0.5, y as f32 * 59.0));
                }
            }
            let laid_out: Vec<usize> = (0..9).filter(|&p| v.laid_out(p)).collect();
            for &a in &laid_out {
                let (min, max) = v.bounds(a);
                points.extend([min, max, Vec2::new(min.x, max.y), Vec2::new(max.x, min.y)]);
                for &b in &laid_out {
                    let (c, d) = v.bounds(b);
                    points.extend([(min + d) / 2.0, (max + c) / 2.0, (min + max + c + d) / 4.0]);
                }
            }
            for p in points {
                let nearest = laid_out.iter().copied().min_by(|&a, &b| v.away(a, p).total_cmp(&v.away(b, p)));
                let w = Vec2::new(p.x, -p.y) * v.zoom;
                assert_eq!(v.from_world(w).map(|(page, _)| page), nearest, "{p:?} in {:?}", v.layout().spec());
            }
        }
    }

    #[test]
    fn scrolls_sideways_as_far_as_the_last_page() {
        let mut v = side_by_side();
        assert!(v.shows(0) && !v.shows(2));
        v.scroll(Vec2::new(1e6, 0.0));
        assert!(!v.shows(0) && v.shows(2));
        assert!((v.viewport().max.x - (v.page_rect(2).max.x + PAGE_GAP)).abs() < 1e-3);
    }

    #[test]
    fn showing_a_page_brings_it_into_view() {
        let mut v = side_by_side();
        v.show_page(2);
        assert!((v.viewport().max.x - (v.page_rect(2).max.x + PAGE_GAP)).abs() < 1e-3);
        assert!((v.viewport().max.y - v.page_top(2)).abs() < 1e-3);
        // Wider than the screen, it fills it from the side it comes in.
        v.set_zoom(2.0);
        v.show_page(0);
        assert!((v.viewport().max.x - v.page_rect(0).max.x).abs() < 1e-3);
        v.show_page(1);
        assert!((v.viewport().min.x - v.page_rect(1).min.x).abs() < 1e-3);
    }

    #[test]
    fn showing_a_page_that_fits_shows_all_of_it_at_any_zoom() {
        // Only the gaps beside it at the zoom do not fit.
        let mut v = wide_view();
        v.set_layout(Layout::horizontal(3));
        for page in [2, 0, 1] {
            v.show_page(page);
            let (r, view) = (v.page_rect(page), v.viewport());
            assert!(r.min.x >= view.min.x && r.max.x <= view.max.x, "{page}: {r:?} {view:?}");
        }
    }

    #[test]
    fn fits_a_page_or_the_whole_layout() {
        let mut v = side_by_side();
        let fits = |v: &View, r: Rect| {
            let view = v.viewport();
            r.min.cmpge(view.min).all() && r.max.cmple(view.max).all()
        };
        let whole = |v: &View| Rect { min: v.page_rect(0).min, max: v.page_rect(2).max };
        v.fit_width(1);
        assert!((v.page_rect(1).width() - (v.size.x - 2.0 * PAGE_GAP)).abs() < 1e-3);
        assert!((v.page_rect(1).center().x - v.center.x).abs() < 1e-3);
        v.fit_layout_width();
        assert!((whole(&v).width() - (v.size.x - 2.0 * PAGE_GAP)).abs() < 1e-3);
        v.set_layout(Layout::columns(3, 2));
        v.fit_page(2);
        assert!(fits(&v, v.page_rect(2)) && !v.viewport().contains(v.page_rect(0).center()));
        v.fit_layout();
        assert!(fits(&v, whole(&v)) && fits(&v, v.page_rect(1)));
    }

    #[test]
    fn zoom_keeps_center_and_scroll_clamps() {
        let mut v = view();
        v.scroll(Vec2::new(0.0, -1000.0));
        let (page, at) = v.from_world(v.center).unwrap();
        v.set_zoom(2.0);
        let (page2, at2) = v.from_world(v.center).unwrap();
        assert_eq!(page, page2);
        assert!((at - at2).length() < 1e-2);
        v.scroll(Vec2::new(0.0, 1e6));
        assert!(v.viewport().min.y < v.page_top(0));
        v.scroll(Vec2::new(0.0, -1e7));
        assert!(v.viewport().max.y > v.page_rect(2).min.y);
    }

    #[test]
    fn zoom_about_a_point_keeps_it_where_it_is_on_screen() {
        let mut v = wide_view();
        v.scroll(Vec2::new(0.0, -1000.0));
        // Off the middle of the screen, on the second page.
        let off = Vec2::new(300.0, -120.0);
        let (page, at) = v.from_world(v.center + off).unwrap();
        for factor in [1.5, 0.8, 100.0] {
            v.zoom_about(factor, v.to_world(page, at));
            assert!((v.to_world(page, at) - v.center - off).length() < 1e-2, "{factor}");
        }
        assert_eq!(v.zoom, MAX_ZOOM);
        // Zoomed out to where the pages are narrower than the screen,
        // they stay in the middle of it.
        v.zoom_about(0.0, v.to_world(page, at));
        assert_eq!((v.zoom, v.center.x), (MIN_ZOOM, 0.0));
    }

    #[test]
    fn ensure_visible_scrolls_minimally() {
        let mut v = view();
        let r = v.rect_to_world(1, Rect::from_corners(Vec2::new(10.0, 100.0), Vec2::new(20.0, 110.0)));
        v.ensure_visible(r, 20.0);
        let view = v.viewport();
        assert!((view.min.y - (r.min.y - 20.0)).abs() < 1e-3);
    }

    #[test]
    fn ensure_visible_fills_the_viewport_with_what_is_larger() {
        let mut v = view();
        // 600pt high, in a viewport 400 high.
        let tall = |v: &View, top: f32| v.rect_to_world(1, Rect::from_corners(Vec2::new(10.0, top), Vec2::new(20.0, top + 600.0)));
        v.ensure_visible(tall(&v, 100.0), 20.0);
        assert!((v.viewport().max.y - tall(&v, 100.0).max.y).abs() < 1e-3);
        // Moved a little down, it is followed as little, rather than
        // shown from its other end.
        for top in [110.0, 120.0, 130.0] {
            let before = v.center;
            v.ensure_visible(tall(&v, top), 20.0);
            assert!((v.center - before).length() <= 10.0 + 1e-3, "{top}: {:?}", v.center - before);
            let (r, view) = (tall(&v, top), v.viewport());
            assert!(r.min.y <= view.min.y && view.max.y <= r.max.y, "{top}");
        }
        // Over all of the viewport, it is shown as it is.
        let before = v.center;
        v.ensure_visible(tall(&v, 0.0), 20.0);
        assert_eq!(v.center, before);
    }

    #[test]
    fn glide_lands_on_the_view() {
        let mut v = view();
        let mut g = Glide::default();
        assert_eq!(g.step(&v, 0.0), Drawn::still(v.center));
        let from = v.center;
        v.scroll(Vec2::new(0.0, -100.0));
        let c = g.step(&v, 0.016).center;
        assert!(c.y < from.y && c.y > v.center.y);
        assert!(g.moving(&v));
        for _ in 0..60 {
            g.step(&v, 0.016);
        }
        assert!(!g.moving(&v));
    }

    #[test]
    fn glide_keeping_up_is_on_the_view_at_once_and_blurred() {
        let mut v = view();
        let mut g = Glide::default();
        let start = g.step(&v, 0.016);
        v.scroll(Vec2::new(0.0, -60.0));
        g.keep_up();
        let drawn = g.step(&v, 0.016);
        assert_eq!(drawn, Drawn::still(v.center));
        // Half of the way back, as the shutter is open.
        assert_eq!(g.trail(drawn), drawn.lerp(start, SHUTTER));
        assert!(g.moving(&v));
        // Only that step: the next glides again.
        let drawn = g.step(&v, 0.016);
        assert_eq!((drawn, g.trail(drawn), g.moving(&v)), (Drawn::still(v.center), drawn, false));
        v.scroll(Vec2::new(0.0, -60.0));
        assert_ne!(g.step(&v, 0.016), Drawn::still(v.center));
    }

    #[test]
    fn glide_landing_blurred_draws_once_more() {
        // A frame so long that the glide lands in it is still blurred back
        // to where it was, so another frame draws it sharp.
        let mut v = view();
        let mut g = Glide::default();
        g.step(&v, 0.0);
        v.scroll(Vec2::new(0.0, -100.0));
        let d = g.step(&v, 0.3);
        assert_eq!(d, Drawn::still(v.center));
        assert_ne!(g.trail(d), d);
        assert!(g.moving(&v));
        let d = g.step(&v, 0.016);
        assert_eq!(g.trail(d), d);
        assert!(!g.moving(&v));
    }

    #[test]
    fn glide_starts_a_screen_away() {
        let mut v = view();
        let mut g = Glide::default();
        g.step(&v, 0.0);
        v.scroll(Vec2::new(0.0, -1e6));
        let c = g.step(&v, 0.0).center;
        assert!((c.y - (v.center.y + v.size.y)).abs() < 1e-3);
    }

    #[test]
    fn glide_lands_far_down_a_long_document() {
        // Past 2^22 logical pixels down, world positions are half a pixel
        // apart, too coarse to come within a quarter of one.
        let page = PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        let mut v = View::new(vec![page; 1000], Vec2::new(624.0, 400.0));
        v.set_zoom(8.0);
        v.scroll(Vec2::new(0.0, -1e9));
        assert!(v.center.y < -4194304.0);
        let mut g = Glide::default();
        g.step(&v, 0.0);
        v.scroll(Vec2::new(0.0, 100.0));
        for _ in 0..60 {
            g.step(&v, 0.016);
        }
        assert!(!g.moving(&v));
    }

    #[test]
    fn glide_trails_half_the_way_it_came() {
        let mut v = view();
        let mut g = Glide::default();
        let d = g.step(&v, 0.0);
        assert_eq!(g.trail(d), d);
        let from = v.center;
        v.scroll(Vec2::new(0.0, -100.0));
        let d = g.step(&v, 0.016);
        let trail = g.trail(d);
        assert!((trail.center - (d.center + (from - d.center) * SHUTTER)).length() < 1e-3);
        assert_eq!(trail.scale, 1.0);
        for _ in 0..60 {
            g.step(&v, 0.016);
        }
        let d = g.step(&v, 0.016);
        assert_eq!(g.trail(d), d);
    }

    #[test]
    fn glide_zooms_from_the_zoom_drawn() {
        let mut v = view();
        v.scroll(Vec2::new(0.0, -300.0));
        let mut g = Glide::default();
        g.step(&v, 0.0);
        let at = v.from_world(v.center).unwrap();
        v.set_zoom(1.5);
        let d = g.step(&v, 0.0);
        // Drawn as before, the same place at the centre.
        assert!((d.scale - 1.0 / 1.5).abs() < 1e-5);
        let (page, point) = v.from_world(d.center).unwrap();
        assert_eq!(page, at.0);
        assert!((point - at.1).length() < 1e-2, "{point:?} {:?}", at.1);
        let d = g.step(&v, 0.016);
        assert!(d.scale > 1.0 / 1.5 && d.scale < 1.0);
        let trail = g.trail(d);
        assert!(trail.scale < d.scale);
        assert!(g.moving(&v));
        for _ in 0..60 {
            g.step(&v, 0.016);
        }
        assert!(!g.moving(&v));
        assert_eq!(g.step(&v, 0.016), Drawn::still(v.center));
    }

    #[test]
    fn glide_draws_no_further_than_pages_are_rendered() {
        // A screen past the view either way, down and across.
        let mut v = view();
        v.set_layout(Layout::horizontal(3));
        v.scroll(Vec2::new(-1e6, 0.0));
        let mut g = Glide::default();
        g.step(&v, 0.0);
        v.set_zoom(2.0);
        v.scroll(Vec2::new(1e6, -1e6));
        let reach = |d: Drawn| (d.center - v.center).abs() + v.size / d.scale / 2.0;
        // Drawn at half the zoom, it starts half a screen away.
        let d = g.step(&v, 0.0);
        assert_eq!(d.scale, 0.5);
        assert!((reach(d) - 1.5 * v.size).abs().max_element() < 1e-2, "{}", reach(d));
        let d = g.step(&v, 0.016);
        assert!(reach(d).cmplt(1.5 * v.size).all() && reach(g.trail(d)).cmplt(1.5 * v.size).all());
    }

    #[test]
    fn glide_zoomed_on_the_way_keeps_the_pages_in_place() {
        let mut v = view();
        let mut g = Glide::default();
        g.step(&v, 0.0);
        v.scroll(Vec2::new(0.0, -100.0));
        let d = g.step(&v, 0.016);
        assert!(g.moving(&v));
        // Points of the page, from the centre of the screen.
        let on_screen = |v: &View, d: Drawn| {
            [Vec2::new(100.0, 150.0), Vec2::new(500.0, 400.0)].map(|p| (v.to_world(0, p) - d.center) * d.scale)
        };
        let before = on_screen(&v, d);
        v.set_zoom(1.5);
        let after = on_screen(&v, g.step(&v, 0.0));
        for (a, b) in before.iter().zip(&after) {
            assert!((*a - *b).length() < 1e-2, "{before:?} {after:?}");
        }
    }

    #[test]
    fn glide_starts_at_most_twice_the_zoom_away() {
        let mut v = view();
        let mut g = Glide::default();
        g.step(&v, 0.0);
        v.set_zoom(8.0);
        assert_eq!(g.step(&v, 0.0).scale, 0.5);
    }

    fn corners(v: &View, x: f32, y: f32) -> Option<[Vec2; 4]> {
        let p = |dx, dy| v.to_world(0, Vec2::new(x + dx, y + dy));
        Some([p(0.0, 0.0), p(8.0, 0.0), p(8.0, 10.0), p(0.0, 10.0)])
    }

    #[test]
    fn cursor_trail_shrinks_from_where_it_was() {
        let v = view();
        let mut g = CursorTrail::default();
        let (from, to) = (corners(&v, 50.0, 100.0), corners(&v, 50.0, 300.0));
        assert_eq!(g.step(&v, from, 0.0), None);
        assert!(g.moving(to));
        // First all the way back, then less.
        assert_eq!(g.step(&v, to, 0.016), from);
        let end = g.step(&v, to, 0.016).unwrap();
        assert!(end[0].y < from.unwrap()[0].y && end[0].y > to.unwrap()[0].y);
        assert_eq!(end[0].x, to.unwrap()[0].x);
        for _ in 0..60 {
            g.step(&v, to, 0.016);
        }
        assert!(!g.moving(to));
        assert_eq!(g.step(&v, to, 0.016), None);
    }

    #[test]
    fn cursor_trail_drawn_into_the_cursor_draws_once_more() {
        let v = view();
        let mut g = CursorTrail::default();
        let (from, to) = (corners(&v, 50.0, 100.0), corners(&v, 50.0, 300.0));
        g.step(&v, from, 0.0);
        assert_eq!(g.step(&v, to, 0.3), from);
        assert!(g.moving(to));
        assert_eq!(g.step(&v, to, 0.016), None);
        assert!(!g.moving(to));
    }

    #[test]
    fn cursor_trail_reaches_a_screen_back_at_most() {
        let v = view();
        let mut g = CursorTrail::default();
        // Down to 300 points into page 2, 1824 points away.
        let (from, to) = (corners(&v, 50.0, 100.0), corners(&v, 50.0, 1924.0));
        g.step(&v, from, 0.0);
        let end = g.step(&v, to, 0.016).unwrap();
        for (e, t) in end.iter().zip(to.unwrap()) {
            assert_eq!(*e - t, Vec2::new(0.0, v.size.y));
        }
    }

    #[test]
    fn cursor_shown_again_leaves_no_trail() {
        let v = view();
        let mut g = CursorTrail::default();
        g.step(&v, corners(&v, 50.0, 100.0), 0.0);
        assert_eq!(g.step(&v, None, 0.016), None);
        assert_eq!(g.step(&v, corners(&v, 50.0, 300.0), 0.016), None);
    }

    #[test]
    fn a_new_layout_lands_at_once() {
        // World positions are of other places then, so neither the view nor
        // the cursor goes there from where it was.
        let mut v = view();
        let (mut g, mut c) = (Glide::default(), CursorTrail::default());
        g.step(&v, 0.0);
        c.step(&v, corners(&v, 50.0, 100.0), 0.0);
        v.set_layout(Layout::horizontal(3));
        v.scroll(Vec2::new(300.0, -200.0));
        let d = g.step(&v, 0.016);
        assert_eq!((d, g.trail(d)), (Drawn::still(v.center), Drawn::still(v.center)));
        assert!(!g.moving(&v));
        assert_eq!(c.step(&v, corners(&v, 50.0, 300.0), 0.016), None);
    }

    #[test]
    fn pages_glide_from_where_they_were_to_a_new_layout() {
        let mut v = view();
        let (mut g, mut pages, mut c) = (Glide::default(), PageGlide::default(), CursorTrail::default());
        // A frame, as the app draws it.
        let step = |g: &mut Glide, pages: &mut PageGlide, v: &View, dt: f32| {
            let d = g.step(v, dt);
            pages.step(v, d, dt);
            assert_eq!(g.trail(d), d);
            d
        };
        let on_screen = |v: &View, d: Drawn, pages: &PageGlide, page| v.page_rect(page).min + pages.offset(page, 0.0) - d.center;
        let d = step(&mut g, &mut pages, &v, 0.0);
        c.step(&v, corners(&v, 50.0, 100.0), 0.0);
        let before = [0, 1, 2].map(|page| on_screen(&v, d, &pages, page));
        // 0 1
        // 2
        v.set_layout(Layout::columns(3, 2));
        v.scroll(Vec2::new(-100.0, 0.0));
        // The view lands at once, and the cursor leaves no trail.
        let d = step(&mut g, &mut pages, &v, 0.0);
        assert_eq!(d, Drawn::still(v.center));
        assert_eq!(c.step(&v, corners(&v, 50.0, 100.0), 0.0), None);
        // Each page starts where it was, at most a screen away.
        assert!((on_screen(&v, d, &pages, 0) - before[0]).length() < 1e-3);
        for page in [1, 2] {
            let off = (before[page] - (v.page_rect(page).min - d.center)).clamp(-v.size, v.size);
            assert!((pages.offset(page, 0.0) - off).length() < 1e-3, "{page}");
        }
        assert_eq!(pages.offset(1, 0.0).y, -v.size.y);
        // Then glides, blurred back the way it came, and lands.
        let start = pages.offset(1, 0.0);
        step(&mut g, &mut pages, &v, 0.016);
        let (off, trail) = (pages.offset(1, 0.0), pages.offset(1, 1.0));
        assert!(off.length() < start.length() && (trail - off.lerp(start, SHUTTER)).length() < 1e-3);
        assert!(pages.moving(&v) && pages.span() > 0.0);
        for _ in 0..60 {
            step(&mut g, &mut pages, &v, 0.016);
        }
        assert!(!pages.moving(&v));
        assert_eq!([0, 1, 2].map(|page| pages.offset(page, 1.0)), [Vec2::ZERO; 3]);
    }

    #[test]
    fn cursor_fades_out_and_in_after_a_while() {
        let v = view();
        let at = corners(&v, 50.0, 100.0);
        let mut b = Blink::default();
        let mut close = |t: f64, opacity: f32, after: f64| {
            let (o, next) = b.step(at, 1.0 + t);
            assert!((o - opacity).abs() < 1e-6, "{o} not {opacity} at {t}");
            assert!((next.unwrap() - after).abs() < 1e-9, "{next:?} not {after} at {t}");
        };
        close(0.0, 1.0, BLINK_WAIT);
        // Repainted each frame as it fades, else when it next does. A
        // quarter of the way into a fade, eased, it has gone 5/32 of it.
        close(BLINK_WAIT + BLINK_FADE / 4.0, 1.0 - 5.0 / 32.0, 0.0);
        close(BLINK_WAIT + BLINK_FADE + 0.05, 0.0, BLINK_OFF - BLINK_FADE - 0.05);
        close(BLINK_WAIT + BLINK_OFF + BLINK_FADE / 4.0, 5.0 / 32.0, 0.0);
        close(BLINK_WAIT + BLINK_OFF + BLINK_FADE + 0.05, 1.0, BLINK_ON - BLINK_FADE - 0.05);
        close(BLINK_WAIT + BLINK_OFF + BLINK_ON + 0.2, 0.0, BLINK_OFF - 0.2);
    }

    #[test]
    fn cursor_stops_blinking_once_shown_in_full() {
        let v = view();
        let at = corners(&v, 50.0, 100.0);
        let mut b = Blink::default();
        b.step(at, 0.0);
        // Hidden at the timeout, it fades in once more before it stops.
        let (o, next) = b.step(at, BLINK_TIMEOUT);
        assert!(o == 0.0 && (next.unwrap() - 0.2).abs() < 1e-9, "{o} {next:?}");
        let shown = BLINK_TIMEOUT + 0.2 + BLINK_FADE;
        let (o, next) = b.step(at, shown - BLINK_FADE / 2.0);
        assert!((o - 0.5).abs() < 1e-6 && next == Some(0.0), "{o} {next:?}");
        // Stopped from then on, give or take rounding.
        assert_eq!(b.step(at, shown + 1e-9), (1.0, None));
        assert_eq!(b.step(at, 1000.0), (1.0, None));
    }

    #[test]
    fn cursor_blink_never_jumps_and_wakes_only_to_fade() {
        let v = view();
        let at = corners(&v, 50.0, 100.0);
        // Also 1e6 s, some 12 days, after the viewer started.
        for start in [0.0, 1e6 + 0.123] {
            let mut b = Blink::default();
            b.step(at, start);
            let dt = 1e-4;
            let (mut last, mut fading, mut end) = (1.0, 0.0, None);
            for i in 0..120_000 {
                let t = i as f64 * dt;
                let (o, next) = b.step(at, start + t);
                // Eased, at most 1.5 times as steep as an even fade.
                assert!((o - last).abs() <= (1.5 * dt / BLINK_FADE) as f32 + 1e-6, "{last} to {o} at {t}");
                last = o;
                let Some(n) = next else {
                    assert_eq!(o, 1.0);
                    end.get_or_insert(t);
                    continue;
                };
                assert!(end.is_none() && n.is_finite() && n >= 0.0, "{n} at {t}");
                // Unchanged until it says it changes.
                let then = Blink { since: b.since, at }.step(at, start + t + n / 2.0).0;
                assert!((then - o).abs() < 1e-6, "{o} to {then} at {t}");
                if n == 0.0 {
                    fading += dt;
                }
            }
            // Fades in once more if hidden or fading at the timeout.
            let end = end.unwrap();
            assert!((BLINK_TIMEOUT..=BLINK_TIMEOUT + BLINK_OFF + BLINK_FADE).contains(&end), "{end}");
            // Repainted each frame only as it fades.
            let fades = 2.0 * ((end - BLINK_WAIT) / (BLINK_OFF + BLINK_ON)).ceil();
            assert!(fading <= fades * (BLINK_FADE + dt), "{fading} s fading");
        }
    }

    #[test]
    fn cursor_blink_starts_over_on_a_key_or_a_move() {
        let v = view();
        let mut b = Blink::default();
        let hidden = BLINK_WAIT + BLINK_FADE + 0.05;
        b.step(corners(&v, 50.0, 100.0), 0.0);
        assert_eq!(b.step(corners(&v, 50.0, 100.0), hidden).0, 0.0);
        assert_eq!(b.step(corners(&v, 50.0, 300.0), hidden).0, 1.0);
        b.reset(20.0);
        assert_eq!(b.step(corners(&v, 50.0, 300.0), 20.0), (1.0, Some(BLINK_WAIT)));
        // Shown again after it was hidden, as when Insert mode ends.
        b.step(None, 30.0);
        assert_eq!(b.step(corners(&v, 50.0, 300.0), 40.0), (1.0, Some(BLINK_WAIT)));
    }

    #[test]
    fn cursor_hidden_asks_for_no_repaints() {
        let v = view();
        let mut b = Blink::default();
        b.step(corners(&v, 50.0, 100.0), 0.0);
        // Hidden as in Insert mode, where keys still reset it.
        assert_eq!(b.step(None, 1.0), (1.0, None));
        b.reset(2.0);
        for t in [2.0, 2.0 + BLINK_WAIT + BLINK_FADE / 2.0, 2.0 + BLINK_WAIT + BLINK_FADE + 0.05] {
            assert_eq!(b.step(None, t), (1.0, None));
        }
    }

    #[test]
    fn glide_lands_at_once_on_resize() {
        let mut v = view();
        let mut g = Glide::default();
        g.step(&v, 0.0);
        v.scroll(Vec2::new(0.0, -100.0));
        v.set_zoom(2.0);
        v.size = Vec2::new(500.0, 300.0);
        let d = g.step(&v, 0.0);
        assert_eq!(d, Drawn::still(v.center));
        assert_eq!(g.trail(d), d);
    }
}
