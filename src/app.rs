//! egui front end: draws pages and overlays and feeds keys to the editor.
//!
//! egui only repaints on input, when the worker wakes it, while the
//! view glides, the pages shake, the cursor's streak shrinks or the
//! cursor fades in or out, and when it next starts to fade, so the
//! viewer sleeps while nothing happens: the cursor blinks only for a
//! while after a key or a move. Everything over the pages is painted
//! immediately each frame straight from the editor state.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align2, Color32, Event, FontId, ImeEvent, Key as EguiKey, Pos2, Shape as EShape, Stroke, TextureHandle,
    TextureOptions, emath::TSTransform, epaint::TextShape, text::CCursor,
};

use crate::editor::{CURSOR, Editor, Effect, Key, Shape, Tool};
use crate::help::{self, Row};
use crate::geom::{Rect, Vec2};
use crate::view::View;
use crate::multiply::{self, Highlights};
use crate::view::{Blink, CursorTrail, Drawn, Fling, Gain, Glide, Pace, PageGlide, Shake};
use crate::canvas::Item;
use crate::worker::{self, ClipKey, Request, Response, Waker, Worker};

// Compiles only if the egui-winit that ViDF depends on for the clipboard
// is eframe's. Another version would get the feature instead, and ViDF
// would quietly copy and paste within itself only.
const _: fn(egui_winit::egui::Context) -> egui::Context = |ctx| ctx;

const STATUS_HEIGHT: f32 = 24.0;
/// Logical pixels a line of the wheel scrolls a window, as egui scrolls,
/// and that zoom it in by e with Ctrl.
const WHEEL_LINE: f32 = 40.0;
const WHEEL_ZOOM: f32 = 400.0;
/// To what power of how far two fingers part on a touchpad a pinch
/// zooms a window: by just as far, it felt slow.
const PINCH_ZOOM: f32 = 3.0;
/// How far the pointer goes from where its button was pressed on the
/// pages before it selects, in logical pixels, so that a click by a hand
/// not quite still selects nothing.
const DRAG_STARTS: f32 = 4.0;
/// How many times as far as two fingers go on a touchpad with Ctrl a
/// window zooms, by how fast they go, in logical pixels a second: as
/// far as they go, it felt slow but for a fine change.
const ZOOM_GAIN: Gain = Gain { from: 200.0, power: 1.0, most: 6.0 };
/// How many times as far as the wheel turns a window scrolls, by how
/// fast it turns, in lines a second: line by line as it is turned by
/// hand, and further as it is spun, to cross pages.
const WHEEL_GAIN: Gain = Gain { from: 10.0, power: 1.0, most: 6.0 };
/// Seconds a line of the wheel is taken to have taken where none came
/// before it, so that one alone scrolls a line.
const WHEEL_ALONE: f32 = 0.2;
/// Seconds after which a line of the wheel counts for half as much in
/// how fast it turns: lines come every few frames, now one sooner and
/// now one later, and told over a frame, as fingers are, a wheel turned
/// 25 lines a second scrolled from 2.1 to 2.9 times as far a line at 60
/// frames a second; so, from 2.3 to 2.7 times.
const WHEEL_EVEN: f32 = 0.05;
const STATUS_FONT: f32 = 14.0;
/// Largest rendered page side in pixels; bounds memory at high zoom.
const MAX_TEXTURE: f32 = 6144.0;
const BACKGROUND: Color32 = Color32::from_rgb(46, 46, 51);
/// The canvas, as the paper of a notebook, dotted at every other cell
/// across and every cell down, about 5 mm apart.
const PAPER: Color32 = Color32::from_rgb(250, 250, 245);
const PAPER_DOT: Color32 = Color32::from_rgb(200, 200, 195);
/// Width of a dot on the paper, and the least room between dots, as
/// those between are left out when zoomed out, in logical pixels.
const PAPER_DOT_SIZE: f32 = 1.5;
const PAPER_DOT_ROOM: f32 = 10.0;
const STATUS_BACKGROUND: Color32 = Color32::from_rgb(26, 26, 31);
const STATUS_TEXT: Color32 = Color32::from_rgb(230, 230, 230);
/// Each window's status line, once the screen is split, as Vim's
/// 'laststatus' shows them by default: the current one's in reverse, as
/// Vim's StatusLine is.
const WINDOW_STATUS_HEIGHT: f32 = 20.0;
const WINDOW_STATUS_FONT: f32 = 13.0;
const WINDOW_STATUS_DIM: Color32 = Color32::from_rgb(150, 150, 155);
/// Width of the line between windows side by side, in logical pixels.
const SEPARATOR: f32 = 2.0;
/// Width of `Shape::Outline`, in logical pixels.
const OUTLINE_WIDTH: f32 = 1.5;
/// Width of `Shape::Line`, in logical pixels.
const LINE_WIDTH: f32 = 1.0;
const HELP_FONT: f32 = 14.0;
const HELP_MARGIN: f32 = 24.0;
const HELP_BACKGROUND: Color32 = Color32::from_rgba_premultiplied(20, 20, 24, 240);
const HELP_HEADING: Color32 = Color32::from_rgb(255, 227, 51);
const HELP_KEYS: Color32 = Color32::from_rgb(128, 191, 255);
/// Pixels of motion blur between the times pages are drawn in a frame.
const BLUR_STEP: f32 = 2.0;
/// Most times pages are drawn in a frame to blur them.
const MAX_BLUR_SAMPLES: usize = 32;
/// Most times what is over the pages and the cursor are drawn in a frame
/// to blur them. Each time is so faint that its opacity and colour round
/// off in 8 bits: drawn 32 times, they show up to 23 levels of 255 off
/// over grey, and the faint orange of matches as yellow, but at most 5
/// levels off drawn 8 times.
const MAX_OVERLAY_SAMPLES: usize = 8;
/// Most times highlights are drawn in a frame to blur them. Each time
/// multiplies by a root of the colour, which in 8 bits rounds back to what
/// was there where that is dark: at 32 times, below 137 of 255 the tint of
/// a 0.89 channel is lost, but at 4 times only below 17, at most 2 levels.
const MAX_HIGHLIGHT_SAMPLES: usize = 4;
/// Opacity of the cursor's streak next to it, to the cursor's own.
const STREAK_OPACITY: f32 = 0.4;
/// Most physical pixels text is laid out at, and scaled up from there:
/// egui leaves out glyphs over 1024 pixels, which some letters, wider or
/// taller than their size, are at less.
const MAX_TEXT_PIXELS: f32 = 512.0;

#[derive(Default)]
struct PageTexture {
    shown: Option<(TextureHandle, f32)>,
    requested: Option<f32>,
}

/// What is kept for each of the editor's windows: its pages, rendered at
/// its zoom, and how it is drawn as it glides.
#[derive(Default)]
struct Pane {
    /// The editor's id of the window.
    id: u64,
    pages: Vec<PageTexture>,
    glide: Glide,
    page_glide: PageGlide,
    cursor: CursorTrail,
    /// How the canvas is drawn as it glides, and the trail of the cursor
    /// on it, kept apart from the pages' as the canvas is elsewhere.
    canvas_glide: Glide,
    canvas_cursor: CursorTrail,
    /// The clips the canvas shows, rendered at its zoom.
    clips: std::collections::HashMap<ClipKey, PageTexture>,
}

impl Pane {
    fn new(id: u64, pages: usize) -> Pane {
        Pane { id, pages: (0..pages).map(|_| PageTexture::default()).collect(), ..Default::default() }
    }
}

struct Viewer {
    ed: Editor,
    worker: Worker,
    opened: bool,
    /// Set once ViDF itself decided to close the window.
    quitting: bool,
    /// One for each of the editor's windows, in its numbering.
    panes: Vec<Pane>,
    /// The id of the window current when the panes were last drawn,
    /// which a window split off is a copy of.
    drawn_current: u64,
    /// Where each window's pages or canvas were drawn last frame, by the
    /// window's id, for the pointer to find them by, as keys before it in
    /// a frame may close windows and number the rest anew.
    areas: Vec<(u64, egui::Rect)>,
    /// The id of the window a button of the pointer was pressed on, and
    /// the button, until let go, and where it last was if it pans the
    /// canvas rather than drawing; ids stay as keys close windows and
    /// number the rest anew.
    held: Option<(u64, egui::PointerButton, Option<Pos2>)>,
    /// The id of the window showing the pages that the primary button
    /// was pressed on, until let go or a key is pressed, and where it was
    /// pressed until the pointer has gone `DRAG_STARTS` from there: from
    /// then on it selects.
    selecting: Option<(u64, Option<Pos2>)>,
    /// What a window scrolled on a touchpad does as it is let go.
    fling: Fling,
    /// How fast two fingers with Ctrl zoom, and the wheel scrolls.
    zoom_pace: Pace,
    wheel_pace: Pace,
    blink: Blink,
    shake: Shake,
    /// The editor's `refused` as last shaken for.
    refused: u64,
    /// Set when the document cannot be opened; reported after the window closes.
    failure: Arc<Mutex<Option<String>>>,
    #[cfg(feature = "e2e")]
    script: Option<e2e::Script>,
}

pub fn run(path: PathBuf) -> Result<(), String> {
    let failure = Arc::new(Mutex::new(None));
    let started = std::cell::Cell::new(false);
    let gpu = if eframe::wgpu::Backends::from_env().is_some() { Gpu::Default } else { Gpu::Vulkan };
    match open(&path, &failure, &started, gpu) {
        Err(e) if fall_back(gpu, started.get(), &e) => open(&path, &failure, &started, Gpu::Default),
        r => r,
    }
    .map_err(|e| e.to_string())?;
    match failure.lock().unwrap().take() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Opens the window on `path` and runs until it closes; `started` is set
/// once the viewer exists.
fn open(
    path: &std::path::Path,
    failure: &Arc<Mutex<Option<String>>>,
    started: &std::cell::Cell<bool>,
    gpu: Gpu,
) -> Result<(), eframe::Error> {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title(format!("{name} - ViDF")).with_app_id("vidf"),
        wgpu_options: wgpu_options(gpu),
        // Pages blurred are drawn over each other up to 32 times, each with
        // the same noise at a pixel, which adds up to a grain about 16 times
        // as strong. Pages and text have no gradients for it to smooth.
        dithering: false,
        // Ours instead, which lines them up with the rest of a line.
        system_font_fallback: false,
        // Ctrl+C, Ctrl+X and Ctrl+V as keys, as egui would make clipboard
        // events of them, and send none for Ctrl+V with nothing copied:
        // ^W ^V splits the window, and ^V pastes only where text goes.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    let fail = failure.clone();
    let path = path.to_owned();
    eframe::run_native(
        "ViDF",
        options,
        Box::new(move |cc| {
            let adapter = cc.wgpu_render_state.as_ref().map(|r| r.adapter.get_info().device_type);
            if gpu == Gpu::Vulkan && adapter == Some(eframe::wgpu::DeviceType::Cpu) {
                return Err(Box::new(OnCpu));
            }
            started.set(true);
            if let Some(rs) = &cc.wgpu_render_state {
                multiply::install(rs);
            }
            // Keys belong to the editor: egui would quit on Ctrl+Q and
            // scale its whole UI on Ctrl+=, Ctrl+- and Ctrl+0.
            cc.egui_ctx.options_mut(|o| {
                o.quit_shortcuts.clear();
                o.zoom_with_keyboard = false;
            });
            cc.egui_ctx.add_font_provider(Arc::new(crate::fonts::Aligned::system()));
            let ctx = cc.egui_ctx.clone();
            let waker = Waker::default();
            let _ = waker.set(Box::new(move || ctx.request_repaint()));
            let worker = worker::spawn(path, waker);
            Ok(Box::new(Viewer {
                ed: Editor::default(),
                worker,
                opened: false,
                quitting: false,
                panes: Vec::new(),
                drawn_current: 0,
                areas: Vec::new(),
                held: None,
                selecting: None,
                fling: Fling::default(),
                zoom_pace: Pace::default(),
                wheel_pace: Pace::default(),
                blink: Blink::default(),
                shake: Shake::default(),
                refused: 0,
                failure: fail,
                #[cfg(feature = "e2e")]
                script: e2e::Script::from_env()?,
            }))
        }),
    )
}

/// The graphics backends to start.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Gpu {
    /// Vulkan alone. egui would also start OpenGL, which on AMD with Mesa
    /// costs 18 MB and 10 threads although Vulkan is used.
    Vulkan,
    /// What `WGPU_BACKEND` names, or else Vulkan and OpenGL, as egui does.
    Default,
}

/// Refuses Vulkan on the CPU, as lavapipe without a Vulkan driver for the
/// GPU, where egui would prefer OpenGL on the GPU.
#[derive(Debug)]
struct OnCpu;

impl std::fmt::Display for OnCpu {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Vulkan runs only on the CPU")
    }
}

impl std::error::Error for OnCpu {}

/// Whether to open the window again with [`Gpu::Default`] after `e`: when
/// Vulkan alone cannot start, as without a Vulkan driver, or runs only on
/// the CPU. Not for other errors, as eframe reuses its event loop for the
/// second window but failing to make one would just fail again, nor once
/// the viewer has started, not to open the document twice.
fn fall_back(gpu: Gpu, started: bool, e: &eframe::Error) -> bool {
    let failed = match e {
        eframe::Error::Wgpu(_) => true,
        eframe::Error::AppCreation(e) => e.is::<OnCpu>(),
        _ => false,
    };
    gpu == Gpu::Vulkan && !started && failed
}

fn wgpu_options(gpu: Gpu) -> eframe::WgpuConfiguration {
    let mut options = eframe::WgpuConfiguration::default();
    if let (Gpu::Vulkan, eframe::egui_wgpu::WgpuSetup::CreateNew(setup)) = (gpu, &mut options.wgpu_setup) {
        setup.instance_descriptor.backends = eframe::wgpu::Backends::VULKAN;
    }
    options
}

/// Keys that egui reports as key presses; printable characters come as text.
fn convert_key(key: EguiKey, ctrl: bool) -> Option<Key> {
    Some(match key {
        EguiKey::Escape => Key::Esc,
        EguiKey::Enter => Key::Enter,
        EguiKey::Backspace => Key::Backspace,
        EguiKey::ArrowUp => Key::Up,
        EguiKey::ArrowDown => Key::Down,
        EguiKey::ArrowLeft => Key::Left,
        EguiKey::ArrowRight => Key::Right,
        EguiKey::PageUp => Key::PageUp,
        EguiKey::PageDown => Key::PageDown,
        _ if ctrl => {
            let name = key.name();
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => Key::Ctrl(c.to_ascii_lowercase()),
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// The parts of `area` that none of `pages`, which may overlap, cover: in
/// bands between their tops and bottoms, the gaps between those across
/// each band.
fn bare_rects(area: egui::Rect, pages: &[egui::Rect]) -> Vec<egui::Rect> {
    let mut ys: Vec<f32> = pages.iter().flat_map(|r| [r.top(), r.bottom()]).chain([area.top(), area.bottom()]).collect();
    ys.retain(|&y| (area.top()..=area.bottom()).contains(&y));
    ys.sort_by(f32::total_cmp);
    ys.dedup();
    let mut out = Vec::new();
    for band in ys.windows(2) {
        let (top, bottom) = (band[0], band[1]);
        let mut across: Vec<_> = pages.iter().filter(|r| r.top() < bottom && r.bottom() > top).collect();
        across.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let mut x = area.left();
        for r in across.into_iter().map(|r| r.x_range()).chain([egui::Rangef::point(area.right())]) {
            let right = r.min.min(area.right());
            if x < right {
                out.push(egui::Rect::from_min_max(Pos2::new(x, top), Pos2::new(right, bottom)));
            }
            x = x.max(r.max);
        }
    }
    out
}

/// Where to draw a page texture of `size` texels rendered at `scale`
/// pixels per point over the page's `rect`. At the current zoom, `current`
/// pixels per point, it goes at whole physical pixels with one texel per
/// pixel, which keeps text sharp; otherwise it is stretched over `rect`
/// until the page is rendered again.
fn page_image_rect(rect: egui::Rect, size: [usize; 2], scale: f32, current: f32, ppp: f32) -> egui::Rect {
    if (scale / current - 1.0).abs() > 1e-4 {
        return rect;
    }
    let min = (rect.min.to_vec2() * ppp).round() / ppp;
    egui::Rect::from_min_size(min.to_pos2(), egui::vec2(size[0] as f32, size[1] as f32) / ppp)
}

/// The opacity to draw something of opacity `a` with the `k`th of `n`
/// times, over the ones before, so that where all cover a place each
/// weighs a/n and they show as it would once: the ones after the kth
/// leave 1 - a (n - 1 - k)/n of what it draws.
fn blur_alpha(a: f32, k: usize, n: usize) -> f32 {
    let n = n as f32;
    (a / n / (1.0 - a * (n - 1.0 - k as f32) / n)).min(1.0)
}

/// The band a quad sweeps from `tail` to `head`, `color` at the head
/// fading out towards the tail.
fn trail_mesh(head: [Pos2; 4], tail: [Pos2; 4], color: Color32) -> egui::Mesh {
    let mut points: Vec<(Pos2, Color32)> =
        head.iter().map(|&p| (p, color)).chain(tail.iter().map(|&p| (p, Color32::TRANSPARENT))).collect();
    points.sort_by(|a, b| a.0.x.total_cmp(&b.0.x).then(a.0.y.total_cmp(&b.0.y)));
    // The convex hull, by Andrew's monotone chain.
    let cross = |o: Pos2, a: Pos2, b: Pos2| (a - o).x * (b - o).y - (a - o).y * (b - o).x;
    let mut hull: Vec<(Pos2, Color32)> = Vec::new();
    for half in [points.clone(), points.into_iter().rev().collect()] {
        let start = hull.len();
        for p in half {
            while hull.len() >= start + 2 && cross(hull[hull.len() - 2].0, hull[hull.len() - 1].0, p.0) <= 0.0 {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    // A fan from the middle, so that the colour changes along the band.
    let mut mesh = egui::Mesh::default();
    let middle = hull.iter().fold(egui::Vec2::ZERO, |m, p| m + p.0.to_vec2()) / hull.len() as f32;
    mesh.colored_vertex(middle.to_pos2(), color.gamma_multiply(0.5));
    let n = hull.len() as u32;
    for (i, (p, c)) in hull.into_iter().enumerate() {
        mesh.colored_vertex(p, c);
        mesh.add_triangle(0, i as u32 + 1, (i as u32 + 1) % n + 1);
    }
    mesh
}

/// Where a world position is on the screen, over `area` drawn as `d`.
fn screen(area: egui::Rect, d: Drawn) -> impl Fn(Vec2) -> Pos2 {
    move |w: Vec2| area.center() + egui::vec2(w.x - d.center.x, d.center.y - w.y) * d.scale
}

/// How the viewport is drawn each of `n` times along the blur from
/// `drawn` back to `trail`, and how far along.
fn blur_times(drawn: Drawn, trail: Drawn, n: usize) -> Vec<(Drawn, f32)> {
    (0..n).map(|k| k as f32 / n as f32).map(|t| (drawn.lerp(trail, t), t)).collect()
}

/// Draws `shapes`, their text laid out for `zoom`, each blurred along
/// `overlay_times`, or highlights along `highlight_times`; `place` puts
/// a point of a page on the screen as the viewport is drawn at a time
/// along the blur, and `image` gives the texture of a clip of a page and
/// the pixels a point it is rendered at, if it is.
#[allow(clippy::too_many_arguments)]
fn draw_shapes(
    painter: &egui::Painter,
    mut shapes: Vec<Shape>,
    zoom: f32,
    overlay_times: &[(Drawn, f32)],
    highlight_times: &[(Drawn, f32)],
    place: impl Fn(Drawn, f32, usize, Vec2) -> Pos2,
    image: impl Fn(ClipKey) -> Option<(egui::TextureId, [usize; 2], f32)>,
) {
    shapes.sort_by(|a, b| a.z().total_cmp(&b.z()));
    // Highlights next to each other in drawing order are drawn at once.
    let mut highlights = Highlights::times(highlight_times.len() as u32);
    for shape in &shapes {
        let highlight = matches!(shape, Shape::Highlight { .. });
        if !highlight && !highlights.is_empty() {
            let done = std::mem::replace(&mut highlights, Highlights::times(highlight_times.len() as u32));
            painter.add(done.shape(painter.clip_rect()));
        }
        // Text is laid out once, at the view's zoom, and scaled each time:
        // at a size of its own each time, egui would render its glyphs
        // again at every size.
        let galley = match shape {
            Shape::Text { text, underline, size, color: [r, g, b], .. } => {
                let laid = (size * zoom).min(MAX_TEXT_PIXELS / painter.pixels_per_point());
                let (font, ink) = (FontId::monospace(laid), color([*r, *g, *b, 1.0]));
                let galley = painter.layout_no_wrap(text.clone(), font, ink);
                // Along the bottom of each row, not egui's underline,
                // which goes as high as a letter from another font
                // would be without fonts::Aligned moving it down.
                let at = |i: usize| galley.pos_from_cursor(CCursor::new(text[..i].chars().count()));
                let mut rows = Vec::new();
                let mut from = underline.start;
                let breaks = text[underline.clone()].match_indices('\n').map(|(i, _)| underline.start + i);
                for to in breaks.chain([underline.end]) {
                    if from < to {
                        let (a, b) = (at(from), at(to));
                        rows.push([a.left_bottom(), egui::pos2(b.left(), a.bottom())]);
                    }
                    from = to + 1;
                }
                Some((galley, ink, rows, size * zoom / laid))
            }
            _ => None,
        };
        // Each shape is blurred with the pages, but for lines drawn by
        // hand, which may be thousands, each tessellated again each time.
        let times = match shape {
            _ if highlight => highlight_times,
            Shape::Path { .. } => &overlay_times[..1],
            _ => overlay_times,
        };
        for (k, &(d, t)) in times.iter().enumerate() {
            let to_page = |page: usize, p: Vec2| place(d, t, page, p);
            let fade = |[r, g, b, a]: [f32; 4]| color([r, g, b, blur_alpha(a, k, times.len())]);
            match shape {
                Shape::Highlight { page, quad, color, .. } => {
                    highlights.push([quad.ul, quad.ur, quad.lr, quad.ll].map(|p| to_page(*page, p)), *color);
                }
                Shape::Quad { page, quad, color: c, .. } => {
                    let points = [quad.ul, quad.ur, quad.lr, quad.ll].map(|p| to_page(*page, p)).to_vec();
                    painter.add(EShape::convex_polygon(points, fade(*c), Stroke::NONE));
                }
                Shape::Outline { page, quad, color: c, .. } => {
                    let points = [quad.ul, quad.ur, quad.lr, quad.ll].map(|p| to_page(*page, p)).to_vec();
                    painter.add(EShape::closed_line(points, Stroke::new(OUTLINE_WIDTH, fade(*c))));
                }
                Shape::Rect { page, rect, color: c, .. } => {
                    let r = egui::Rect::from_two_pos(to_page(*page, rect.min), to_page(*page, rect.max));
                    painter.rect_filled(r, 0.0, fade(*c));
                }
                Shape::Line { page, from, to, color: c, .. } => {
                    painter.line_segment([to_page(*page, *from), to_page(*page, *to)], Stroke::new(LINE_WIDTH, fade(*c)));
                }
                Shape::Image { page, of, source, scale, rect, .. } => {
                    let r = egui::Rect::from_two_pos(to_page(*page, rect.min), to_page(*page, rect.max));
                    let tint = Color32::WHITE.gamma_multiply(blur_alpha(1.0, k, times.len()));
                    let Some((tex, size, rendered)) = image(ClipKey::new(*of, *source, *scale)) else {
                        painter.rect_filled(r, 0.0, tint);
                        continue;
                    };
                    // The whole pixels that cover the area, of those
                    // rendered, as many as it is drawn on.
                    let px = (source.size() * rendered).round();
                    let uv = egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(px.x / size[0] as f32, px.y / size[1] as f32));
                    let ppp = painter.pixels_per_point();
                    let at = page_image_rect(r, [px.x as usize, px.y as usize], rendered, r.width() * ppp / source.width(), ppp);
                    painter.image(tex, at, uv, tint);
                }
                Shape::Path { page, points, width, color: c, .. } => {
                    let width = width * zoom * d.scale;
                    let points: Vec<Pos2> = points.iter().map(|&p| to_page(*page, p)).collect();
                    match &points[..] {
                        [p] => painter.circle_filled(*p, width / 2.0, fade(*c)),
                        _ => painter.add(egui::epaint::PathShape::line(points, Stroke::new(width, fade(*c)))),
                    };
                }
                Shape::Text { page, at, .. } => {
                    let Some((galley, ink, rows, grown)) = &galley else { continue };
                    let pos = to_page(*page, *at);
                    let opacity = blur_alpha(1.0, k, times.len());
                    let mut text = TextShape::new(pos, galley.clone(), *ink).with_opacity_factor(opacity);
                    let scale = d.scale * grown;
                    if scale != 1.0 {
                        // Scaled about where it starts.
                        text.transform(TSTransform::new(pos.to_vec2() * (1.0 - scale), scale));
                    }
                    painter.add(text);
                    for row in rows {
                        let ends = row.map(|p| pos + p.to_vec2() * scale);
                        painter.line_segment(ends, Stroke::new(1.0, ink.gamma_multiply(opacity)));
                    }
                }
            }
        }
    }
    if !highlights.is_empty() {
        painter.add(highlights.shape(painter.clip_rect()));
    }
}

/// Draws the cursor at its `corners`, in world positions, as opaque as
/// it is `shown`, blurred along `times`, over the trail it leaves back to
/// the corners of its `end`, drawn as `drawn`; `place` puts a world
/// position on the screen as the viewport is drawn at a time along the
/// blur.
fn draw_cursor(
    painter: &egui::Painter,
    (corners, end, shown): ([Vec2; 4], Option<[Vec2; 4]>, f32),
    drawn: Drawn,
    times: &[(Drawn, f32)],
    place: impl Fn(Drawn, f32, Vec2) -> Pos2,
) {
    if let Some(end) = end {
        let to_screen = |w: Vec2| place(drawn, 0.0, w);
        let [r, g, b, a] = CURSOR;
        let color = color([r, g, b, a * STREAK_OPACITY]);
        painter.add(trail_mesh(corners.map(to_screen), end.map(to_screen), color));
    }
    // Each time so faint that where all cover it shows as it would once.
    let [r, g, b, a] = CURSOR;
    let faint = color([r, g, b, 1.0 - (1.0 - a * shown).powf(1.0 / times.len() as f32)]);
    for &(d, t) in times {
        let points = corners.map(|c| place(d, t, c)).to_vec();
        painter.add(EShape::convex_polygon(points, faint, Stroke::NONE));
    }
}

/// Dots the paper of the canvas over `area`, drawn as `d` by `view`, on
/// the corners of cells, at every other one across and every one down,
/// or as many of those as leave room between them.
fn draw_paper_dots(painter: &egui::Painter, area: egui::Rect, view: &View, d: Drawn) {
    let mut step = crate::canvas::CELL * Vec2::new(2.0, 1.0);
    while step.min_element() * view.zoom * d.scale < PAPER_DOT_ROOM {
        step *= 2.0;
    }
    let to_screen = screen(area, d);
    let world = |p: Pos2| d.center + Vec2::new(p.x - area.center().x, area.center().y - p.y) / d.scale;
    let (a, b) = (view.canvas_at(world(area.left_top())), view.canvas_at(world(area.right_bottom())));
    let (first, last) = ((a / step).ceil(), (b / step).floor());
    let mut mesh = egui::Mesh::default();
    let half = egui::vec2(PAPER_DOT_SIZE, PAPER_DOT_SIZE) / 2.0;
    for y in first.y as i64..=last.y as i64 {
        for x in first.x as i64..=last.x as i64 {
            let at = to_screen(view.canvas_to_world(Vec2::new(x as f32, y as f32) * step));
            mesh.add_colored_rect(egui::Rect::from_min_max(at - half, at + half), PAPER_DOT);
        }
    }
    painter.add(mesh);
}

/// Draws the overview of keys over `area`, in no more columns than fit,
/// scrolled to `ed.help_scroll`, which it keeps in range.
fn draw_help(ed: &mut Editor, painter: &egui::Painter, area: egui::Rect) {
    let font = FontId::monospace(HELP_FONT);
    let (char_w, row_h) = painter.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font) * 1.25));
    // Text goes on whole pixels; rows a fraction of a pixel apart would be
    // spaced unevenly.
    let ppp = painter.pixels_per_point();
    let row_h = (row_h * ppp).round() / ppp;
    let inner = area.shrink(HELP_MARGIN);
    let cols = help::columns((inner.width() / char_w) as usize);
    // The title, the note and a blank line stay put; the columns scroll.
    let visible = ((inner.height() / row_h) as usize).saturating_sub(3).max(1);
    let rows = cols.iter().map(Vec::len).max().unwrap_or(0);
    let end = rows.saturating_sub(visible);
    ed.help_end = Some(end);
    ed.help_scroll = ed.help_scroll.min(end);

    painter.rect_filled(area, 0.0, HELP_BACKGROUND);
    let n = cols.len();
    let width = (n * help::column_width() + (n - 1) * help::GAP) as f32 * char_w;
    let left = (inner.center().x - width / 2.0).max(inner.left());
    let text = |x: f32, row: usize, s: &str, color| {
        painter.text(Pos2::new(x, inner.top() + row as f32 * row_h), Align2::LEFT_TOP, s, font.clone(), color);
    };
    text(left, 0, help::TITLE, HELP_HEADING);
    // Where the columns are scrolled to, put as Vim's ruler puts it.
    let hint = match ed.help_scroll {
        _ if end == 0 => help::HINT.to_owned(),
        0 => format!("{}   Top", help::HINT_SCROLL),
        s if s == end => format!("{}   Bot", help::HINT_SCROLL),
        s => format!("{}   {}%", help::HINT_SCROLL, s * 100 / end),
    };
    // Flush with the columns, or with the margin when they are cut off.
    let right = (left + width).min(inner.right());
    let hint_x = (right - hint.len() as f32 * char_w).max(left + (help::TITLE.len() + 4) as f32 * char_w);
    text(hint_x, 0, &hint, STATUS_TEXT);
    text(left, 1, help::NOTE, STATUS_TEXT);
    let key_w = help::key_width() as f32 * char_w;
    for (c, col) in cols.iter().enumerate() {
        let x = left + (c * (help::column_width() + help::GAP)) as f32 * char_w;
        for (i, row) in col.iter().skip(ed.help_scroll).take(visible).enumerate() {
            match *row {
                Row::Title(t) => text(x, i + 3, t, HELP_HEADING),
                Row::Keys(k, d) => {
                    text(x, i + 3, k, HELP_KEYS);
                    text(x + key_w, i + 3, d, STATUS_TEXT);
                }
                Row::Blank => {}
            }
        }
    }
}

/// Asks for the pages that `view` shows or soon may to be rendered for
/// `pane`, unless `elsewhere` has one at the scale wanted already, and
/// frees those far off. Says whether it took any from `elsewhere`.
fn request_pane_renders(
    worker: &Worker,
    view: &View,
    pane: &mut Pane,
    dpr: f32,
    elsewhere: impl Fn(usize, f32) -> Option<TextureHandle>,
) -> bool {
    if view.is_empty() {
        return false;
    }
    let vp = view.viewport();
    // Render one screen ahead, as far as a glide may draw, and free
    // textures more than two screens above or below, but half a screen
    // beside those rendered ahead, as pages side by side are many.
    let near = Rect::from_center_size(vp.center(), vp.size() * 3.0);
    let far = Rect::from_center_size(vp.center(), vp.size() * Vec2::new(4.0, 5.0));
    let mut wanted = Vec::new();
    for (page, pt) in pane.pages.iter_mut().enumerate() {
        let r = view.page_rect(page);
        let overlaps = |a: Rect| view.laid_out(page) && r.max.cmpge(a.min).all() && r.min.cmple(a.max).all();
        if overlaps(near) {
            let info = &view.pages[page];
            let scale = (view.zoom * dpr).min(MAX_TEXTURE / info.size.max_element());
            let close = |s: Option<f32>| s.is_some_and(|s| (s / scale - 1.0).abs() < 0.01);
            if !close(pt.shown.as_ref().map(|s| s.1)) && !close(pt.requested) {
                let away = (r.min - vp.center()).max(vp.center() - r.max).max(Vec2::ZERO).length();
                wanted.push((away, page, scale));
            }
        } else if !overlaps(far) {
            pt.shown = None;
            if pt.requested.take().is_some() {
                let _ = worker.tx.send(Request::Cancel { window: pane.id, page });
            }
        }
    }
    // Nearest to the middle of the screen first, as in a grid many pages
    // are near it, and the worker renders them in turn.
    wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut took = false;
    for (_, page, scale) in wanted {
        let pt = &mut pane.pages[page];
        match elsewhere(page, scale) {
            Some(tex) => {
                pt.shown = Some((tex, scale));
                // One asked for at another zoom would replace it.
                if pt.requested.take().is_some() {
                    let _ = worker.tx.send(Request::Cancel { window: pane.id, page });
                }
                took = true;
            }
            None => {
                let _ = worker.tx.send(Request::Render { window: pane.id, page, scale });
                pt.requested = Some(scale);
            }
        }
    }
    took
}

/// Asks for the clips that window `i`'s canvas shows or soon may to be
/// rendered for `pane` at its zoom, as `request_pane_renders` asks for
/// pages, and frees those far off or gone.
fn request_clip_renders(worker: &Worker, ed: &Editor, i: usize, pane: &mut Pane, dpr: f32) {
    let view = ed.window_canvas_view(i);
    let vp = view.viewport();
    let near = Rect::from_center_size(vp.center(), vp.size() * 3.0);
    let far = Rect::from_center_size(vp.center(), vp.size() * Vec2::new(4.0, 5.0));
    let (mut kept, mut asked) = (std::collections::HashSet::new(), Vec::new());
    for it in &ed.canvas {
        let Item::Clip { page, rect, scale, .. } = it else { continue };
        let b = it.bounds();
        let r = Rect::from_corners(view.canvas_to_world(b.min), view.canvas_to_world(b.max));
        let overlaps = |a: Rect| r.max.cmpge(a.min).all() && r.min.cmple(a.max).all();
        let key = ClipKey::new(*page, *rect, *scale);
        if overlaps(near) {
            let wanted = (view.zoom * scale * dpr).min(MAX_TEXTURE / rect.size().max_element().max(1.0));
            let close = |s: Option<f32>| s.is_some_and(|s| (s / wanted - 1.0).abs() < 0.01);
            let t = pane.clips.entry(key).or_default();
            if !close(t.shown.as_ref().map(|s| s.1)) && !close(t.requested) {
                let away = (r.min - vp.center()).max(vp.center() - r.max).max(Vec2::ZERO).length();
                asked.push((away, key, wanted));
                t.requested = Some(wanted);
            }
        }
        if overlaps(far) {
            kept.insert(key);
        }
    }
    // Nearest to the middle of the screen first, as pages are.
    asked.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, clip, scale) in asked {
        let _ = worker.tx.send(Request::RenderClip { window: pane.id, clip, scale });
    }
    // Renders of an area at a size since left are kept to show until it
    // is rendered at the size it is, as when a clip is made larger.
    let waiting: std::collections::HashSet<_> =
        kept.iter().filter(|k| pane.clips.get(k).is_none_or(|t| t.shown.is_none())).map(ClipKey::area).collect();
    let id = pane.id;
    pane.clips.retain(|key, t| {
        let wanted = kept.contains(key);
        // Nor is one no longer wanted rendered, if it is not yet.
        if !wanted && t.requested.take().is_some() {
            let _ = worker.tx.send(Request::CancelClip { window: id, clip: *key });
        }
        wanted || t.shown.is_some() && waiting.contains(&key.area())
    });
}

fn color(c: [f32; 4]) -> Color32 {
    let [r, g, b, a] = c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

impl Viewer {
    fn poll_worker(&mut self, ctx: &egui::Context) {
        let responses: Vec<Response> = self.worker.rx.lock().unwrap().try_iter().collect();
        for resp in responses {
            match resp {
                Response::Opened { pages, annots, canvas, older_canvas, warning } => {
                    let size = ctx.content_rect().size();
                    let viewport = Vec2::new(size.x, (size.y - STATUS_HEIGHT).max(1.0));
                    let n = pages.len();
                    self.ed.open(pages, annots, canvas, viewport);
                    self.ed.older_canvas = older_canvas;
                    self.panes = vec![Pane::new(self.ed.window_id(0), n)];
                    if let Some(w) = warning {
                        self.ed.message = w;
                    }
                    self.opened = true;
                }
                Response::Text { page, text } => self.ed.set_text(page, text),
                Response::Rendered { window, page, scale, image } => {
                    // For the window it was rendered for, unless it has
                    // closed since, or the render was cancelled while under
                    // way, as the page is no longer near the view; and for
                    // any other waiting for the page at the same zoom,
                    // which need not render it too.
                    let waits = |p: &Pane| {
                        let requested = p.pages.get(page).and_then(|pt| pt.requested);
                        requested.is_some_and(|s| p.id == window || s == scale)
                    };
                    if !self.panes.iter().any(waits) {
                        continue;
                    }
                    let tex = ctx.load_texture(format!("page-{page}"), image, TextureOptions::LINEAR);
                    for pane in self.panes.iter_mut().filter(|p| waits(p)) {
                        let pt = &mut pane.pages[page];
                        if pt.requested == Some(scale) {
                            pt.requested = None;
                            if pane.id != window {
                                let _ = self.worker.tx.send(Request::Cancel { window: pane.id, page });
                            }
                        }
                        pt.shown = Some((tex.clone(), scale));
                    }
                }
                Response::RenderedClip { window, clip, scale, image } => {
                    // For the window it was rendered for, unless it no longer
                    // waits for it; at a zoom left since, shown stretched
                    // until rendered at the new one, as pages are.
                    let pane = self.panes.iter_mut().find(|p| p.id == window);
                    let Some(t) = pane.and_then(|p| p.clips.get_mut(&clip)).filter(|t| t.requested.is_some()) else {
                        continue;
                    };
                    if t.requested == Some(scale) {
                        t.requested = None;
                    }
                    t.shown = Some((ctx.load_texture(format!("clip-{}", clip.page), image, TextureOptions::LINEAR), scale));
                }
                Response::Saved(result) => {
                    let fx = self.ed.saved(result);
                    self.apply(ctx, fx);
                }
                Response::Failed(e) if !self.opened => {
                    *self.failure.lock().unwrap() = Some(e);
                    self.quit(ctx);
                }
                Response::Failed(e) => self.ed.fail(e),
            }
        }
    }

    fn press(&mut self, ctx: &egui::Context, k: Key) {
        self.blink.reset(ctx.input(|i| i.time));
        // A key may move the window that goes on, which would go on from
        // there.
        self.fling.stop();
        // Nor does the pointer go on selecting what the key may have ended.
        self.selecting = None;
        let fx = self.ed.key(k);
        self.apply(ctx, fx);
    }

    fn quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn apply(&mut self, ctx: &egui::Context, effects: Vec<Effect>) {
        for fx in effects {
            match fx {
                Effect::Save => {
                    let (annots, canvas) = (self.ed.annots.clone(), self.ed.canvas.clone());
                    let _ = self.worker.tx.send(Request::Save { annots, canvas });
                }
                Effect::Quit => self.quit(ctx),
                Effect::Yank(text) => ctx.copy_text(text),
                Effect::Paste => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                    // The text comes as an event, which the next frame takes.
                    ctx.request_repaint();
                }
            }
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        if !self.opened {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        for ev in events {
            let keys: Vec<Key> = match ev {
                Event::Text(s) => s.chars().map(Key::Char).collect(),
                // Composed, the text comes as keys, as if typed, which
                // gives no line breaks or other control characters.
                Event::Ime(ImeEvent::Commit(s)) => {
                    self.ed.compose("");
                    s.chars().filter(|c| !c.is_control()).map(Key::Char).collect()
                }
                Event::Ime(ImeEvent::Preedit { text, .. }) => {
                    // Composed on, it shows the cursor again as a key does,
                    // but not each time some input methods send it again.
                    if self.ed.line_preedit().is_some_and(|p| p != text) {
                        self.blink.reset(ctx.input(|i| i.time));
                    }
                    self.ed.compose(&text);
                    continue;
                }
                // The input method leaves with the keyboard, and Wayland
                // asks for what it composed to be dropped, which no event
                // of egui's does.
                Event::WindowFocused(false) => {
                    self.ed.compose("");
                    continue;
                }
                Event::Key { key, pressed: true, modifiers, .. } => convert_key(key, modifiers.ctrl).into_iter().collect(),
                // As ^V asks for it, or from a key of its own.
                Event::Paste(text) => {
                    // Typed as a key, it shows the cursor again as a key does.
                    self.blink.reset(ctx.input(|i| i.time));
                    self.ed.paste(&text);
                    continue;
                }
                _ => continue,
            };
            for k in keys {
                self.press(ctx, k);
            }
        }
    }

    /// The window whose pages or canvas were drawn under `pos` last
    /// frame, if it is still open.
    fn window_at(&self, pos: Pos2) -> Option<usize> {
        let id = self.areas.iter().find(|a| a.1.contains(pos))?.0;
        (0..self.ed.window_count()).find(|&i| self.ed.window_id(i) == id)
    }

    /// Where window `i`'s pages or canvas were drawn last frame, if they
    /// were.
    fn area(&self, i: usize) -> Option<egui::Rect> {
        let id = self.ed.window_id(i);
        self.areas.iter().find(|a| a.0 == id).map(|a| a.1)
    }

    /// The point of window `i`'s canvas under `pos` on the screen, if it
    /// was drawn last frame.
    fn canvas_point(&self, i: usize, pos: Pos2) -> Option<Vec2> {
        let (area, view) = (self.area(i)?, self.ed.window_canvas_view(i));
        Some(view.canvas_at(view.center + Vec2::new(pos.x - area.center().x, area.center().y - pos.y)))
    }

    /// The world position of window `i`'s pages under `pos` on the
    /// screen, if they were drawn last frame.
    fn pages_point(&self, i: usize, pos: Pos2) -> Option<Vec2> {
        let (area, view) = (self.area(i)?, self.ed.window_view(i));
        Some(view.center + Vec2::new(pos.x - area.center().x, area.center().y - pos.y))
    }

    /// Feeds the pointer to the windows. The wheel, or two fingers on a
    /// touchpad, scrolls the one it is over, smoothly, or zooms it with
    /// Ctrl, as a pinch does, about where the pointer is. Under the
    /// fingers it lands at once, as they move it, further the faster they
    /// go, and only across or down if they go mostly that way. Let go of by
    /// the fingers as they scroll it, it goes on, ever slower, until it
    /// is scrolled or zoomed again, a button or a key is pressed, or it
    /// can go no further. On one showing
    /// the pages, the primary button makes it current and puts the cursor
    /// where it is pressed, and dragged from there selects to where the
    /// pointer is. On one showing the canvas, the primary button
    /// draws, or moves what it is pressed on with Ctrl, the secondary one
    /// erases, and the middle one pans, each until let go or the pointer
    /// leaves the window. Panned by the button or zoomed, what a window
    /// shows lands at once. Under the overview of keys, which covers the
    /// windows, none do.
    fn pointer(&mut self, ctx: &egui::Context) {
        if !self.opened {
            return;
        }
        let (events, hover, now) = ctx.input(|i| (i.events.clone(), i.pointer.latest_pos(), i.time));
        let mut at = hover;
        let help = self.ed.help_shown();
        if help {
            self.fling.stop();
        }
        // How far the fingers scrolled on a touchpad in the frame, in all,
        // and so how many times as far it scrolls.
        let fingers = |ev: &Event| match ev {
            Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, source, modifiers, .. }
                if *source != egui::MouseWheelSource::Momentum && !modifiers.ctrl =>
            {
                Vec2::new(delta.x, delta.y)
            }
            _ => Vec2::ZERO,
        };
        let went: Vec2 = events.iter().map(fingers).sum();
        let gain = if went == Vec2::ZERO { 1.0 } else { self.fling.gain(went, now) };
        // As for how far they went up or down with Ctrl, which zooms, and
        // for how many lines the wheel turned without, which scrolls.
        let (mut zoomed, mut turned) = (0.0, egui::Vec2::ZERO);
        for ev in &events {
            match ev {
                Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, source, modifiers, .. }
                    if *source != egui::MouseWheelSource::Momentum && modifiers.ctrl =>
                {
                    zoomed += delta.y
                }
                Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, modifiers, .. } if !modifiers.ctrl => {
                    turned += *delta
                }
                _ => {}
            }
        }
        let zoom_gain = match zoomed == 0.0 {
            true => 1.0,
            false => ZOOM_GAIN.at(self.zoom_pace.went(zoomed.abs(), now, 1.0 / 60.0, 1.0 / 60.0)),
        };
        let wheel_gain = match turned == egui::Vec2::ZERO {
            true => 1.0,
            false => WHEEL_GAIN.at(self.wheel_pace.went(turned.length(), now, WHEEL_ALONE, WHEEL_EVEN)),
        };
        for ev in events {
            if matches!(ev, Event::PointerButton { pressed: true, .. } | Event::Zoom(_)) {
                self.fling.stop();
            }
            if matches!(
                ev,
                Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, .. }
                    | Event::PointerGone
                    | Event::WindowFocused(false)
            ) {
                self.selecting = None;
            }
            match ev {
                Event::PointerButton { pos, button, pressed: true, modifiers } if self.held.is_none() && !help => {
                    let Some(i) = self.window_at(pos) else { continue };
                    if !self.ed.window_on_canvas(i) {
                        let at = self.pages_point(i, pos).filter(|_| button == egui::PointerButton::Primary);
                        // It shows the cursor again as a key does.
                        if at.is_some_and(|at| self.ed.click(i, at)) {
                            self.blink.reset(ctx.input(|i| i.time));
                            self.selecting = Some((self.ed.window_id(i), Some(pos)));
                        }
                        continue;
                    }
                    let tool = match button {
                        egui::PointerButton::Middle => {
                            self.held = Some((self.ed.window_id(i), button, Some(pos)));
                            continue;
                        }
                        egui::PointerButton::Primary if modifiers.ctrl => Tool::Hand,
                        egui::PointerButton::Primary => Tool::Pen,
                        egui::PointerButton::Secondary => Tool::Eraser,
                        _ => continue,
                    };
                    if self.canvas_point(i, pos).is_some_and(|at| self.ed.press(i, tool, at)) {
                        self.held = Some((self.ed.window_id(i), button, None));
                    }
                }
                Event::PointerMoved(pos) => {
                    at = Some(pos);
                    if let Some((id, pressed)) = self.selecting {
                        // Gone, left for another, or showing the canvas, as
                        // keys may leave it.
                        let i = self.ed.current_window();
                        if self.ed.window_id(i) != id || self.ed.window_on_canvas(i) {
                            self.selecting = None;
                        } else if !help && pressed.is_none_or(|p| (pos - p).length() >= DRAG_STARTS) {
                            self.selecting = Some((id, None));
                            if self.pages_point(i, pos).is_some_and(|at| self.ed.select_to(at)) {
                                self.blink.reset(now);
                            }
                        }
                        continue;
                    }
                    let Some((id, button, last)) = self.held else { continue };
                    // Gone, or showing the pages again, as keys may leave it.
                    let window = (0..self.ed.window_count()).find(|&i| self.ed.window_id(i) == id);
                    let Some(i) = window.filter(|&i| self.ed.window_on_canvas(i) && self.area(i).is_some()) else {
                        self.held = None;
                        continue;
                    };
                    match last {
                        Some(last) => {
                            if !help {
                                self.ed.pan_canvas(i, Vec2::new(pos.x - last.x, pos.y - last.y));
                                self.land(i);
                            }
                            self.held = Some((id, button, Some(pos)));
                        }
                        None => self.ed.drag(self.canvas_point(i, pos).unwrap()),
                    }
                }
                // Only the button held lets go of what it does.
                Event::PointerButton { button, pressed: false, .. } if self.held.is_some_and(|h| h.1 == button) => {
                    self.let_go();
                }
                // Nor is the button let go seen once the pointer leaves.
                Event::PointerGone | Event::WindowFocused(false) => self.let_go(),
                Event::MouseWheel { .. } | Event::Zoom(_) if help => {}
                Event::MouseWheel { unit, delta, modifiers, phase, source } => {
                    // Fingers, but where what they let go of is made to go
                    // on already, and scrolling rather than zooming.
                    let fingers = unit == egui::MouseWheelUnit::Point && source != egui::MouseWheelSource::Momentum;
                    let fingers = fingers && !modifiers.ctrl;
                    if delta == egui::Vec2::ZERO {
                        if fingers && phase == egui::TouchPhase::End {
                            self.fling.let_go(now);
                        }
                        // Lifted, with Ctrl or without, they come down
                        // again to zoom as fast as fingers do at first,
                        // not as slowly as since they last went.
                        if unit == egui::MouseWheelUnit::Point && phase == egui::TouchPhase::End {
                            self.zoom_pace = Pace::default();
                        }
                        continue;
                    }
                    let Some((i, pos)) = at.and_then(|p| Some((self.window_at(p)?, p))) else { continue };
                    // Further the faster, each by its own speed: fingers
                    // that scroll, fingers that zoom with Ctrl, and the
                    // wheel that scrolls. Where what the fingers let go of
                    // is made to go on already, it is also made to go
                    // further the faster.
                    let by = match unit {
                        egui::MouseWheelUnit::Point if fingers => delta * gain,
                        egui::MouseWheelUnit::Point if source != egui::MouseWheelSource::Momentum => delta * zoom_gain,
                        egui::MouseWheelUnit::Point => delta,
                        egui::MouseWheelUnit::Line if !modifiers.ctrl => delta * WHEEL_LINE * wheel_gain,
                        egui::MouseWheelUnit::Line => delta * WHEEL_LINE,
                        egui::MouseWheelUnit::Page => delta * self.area(i).map_or(0.0, |a| a.height()),
                    };
                    let mut by = Vec2::new(by.x, by.y);
                    // With Shift the wheel, which turns but up and down,
                    // scrolls across; fingers go either way as it is. Not
                    // where it comes as turned across already, as on macOS.
                    if modifiers.shift && !modifiers.ctrl && unit != egui::MouseWheelUnit::Point && by.x == 0.0 {
                        by = Vec2::new(by.y, 0.0);
                    }
                    if fingers {
                        by = self.fling.kept(by, phase == egui::TouchPhase::Start);
                        self.fling.scrolled(self.ed.window_id(i), by, now);
                    } else {
                        self.fling.stop();
                    }
                    if modifiers.ctrl {
                        self.zoom_at(i, (by.y / WHEEL_ZOOM).exp(), pos);
                    } else {
                        self.pan(i, by);
                    }
                    // Under the fingers, it goes with them.
                    if fingers {
                        self.keep_up(i);
                    }
                }
                Event::Zoom(factor) => {
                    if let Some((i, pos)) = at.and_then(|p| Some((self.window_at(p)?, p))) {
                        self.zoom_at(i, factor.powf(PINCH_ZOOM), pos);
                    }
                }
                _ => {}
            }
        }
        if let Some((id, by)) = self.fling.step(now) {
            // Until the window is gone, or what it shows is as far as it
            // goes, as pages at their end.
            let window = (0..self.ed.window_count()).find(|&i| self.ed.window_id(i) == id);
            if !window.is_some_and(|i| self.pan(i, by) || by == Vec2::ZERO) {
                self.fling.stop();
            }
            // As it went with the fingers.
            if let Some(i) = window {
                self.keep_up(i);
            }
        }
        if self.fling.moving() {
            ctx.request_repaint();
        }
    }

    /// Scrolls what window `i` shows by `by` logical pixels, as it is
    /// dragged, and says whether that moved it.
    fn pan(&mut self, i: usize, by: Vec2) -> bool {
        let center = |v: &Viewer| match v.ed.window_on_canvas(i) {
            true => v.ed.window_canvas_view(i).center,
            false => v.ed.window_view(i).center,
        };
        let before = center(self);
        match self.ed.window_on_canvas(i) {
            true => self.ed.pan_canvas(i, by),
            false => self.ed.pan_pages(i, by),
        }
        center(self) != before
    }

    /// Zooms what window `i` shows by `factor`, keeping what is under
    /// `pos` on the screen there, where it is on the next frame,
    /// blurred on the way.
    fn zoom_at(&mut self, i: usize, factor: f32, pos: Pos2) {
        if self.ed.window_on_canvas(i) {
            let Some(at) = self.canvas_point(i, pos) else { return };
            self.ed.zoom_canvas_at(i, factor, at);
        } else {
            let Some(at) = self.pages_point(i, pos) else { return };
            self.ed.zoom_pages_at(i, factor, at);
        }
        self.keep_up(i);
    }

    /// Shows what window `i` shows where the pointer moved it at once, as
    /// it moves under the pointer, rather than glide there behind it, which
    /// would also put a line begun on the canvas on the way off where it
    /// was drawn.
    fn land(&mut self, i: usize) {
        let (id, on_canvas) = (self.ed.window_id(i), self.ed.window_on_canvas(i));
        if let Some(pane) = self.panes.iter_mut().find(|p| p.id == id) {
            if on_canvas { pane.canvas_glide.land() } else { pane.glide.land() }
        }
    }

    /// Shows what window `i` shows where the fingers scrolled it on the
    /// next frame, blurred on the way there, rather than glide behind them.
    fn keep_up(&mut self, i: usize) {
        let (id, on_canvas) = (self.ed.window_id(i), self.ed.window_on_canvas(i));
        if let Some(pane) = self.panes.iter_mut().find(|p| p.id == id) {
            if on_canvas { pane.canvas_glide.keep_up() } else { pane.glide.keep_up() }
        }
    }

    /// Ends what the button held does.
    fn let_go(&mut self) {
        if let Some((_, _, None)) = self.held.take() {
            self.ed.release();
        }
    }

    /// Keeps a pane for each of the editor's windows: those of windows
    /// closed go, and a window split off starts with the pages of the one
    /// it was split from, at the same zoom, rather than render them again.
    fn sync_panes(&mut self) {
        let ids: Vec<u64> = (0..self.ed.window_count()).map(|i| self.ed.window_id(i)).collect();
        if self.panes.iter().map(|p| p.id).eq(ids.iter().copied()) {
            return;
        }
        let mut old = std::mem::take(&mut self.panes);
        // Every window split off since the last frame, as several are when
        // keys come faster than frames, most likely from the one current
        // then, and with the clips of its canvas.
        let from = old.iter().find(|p| p.id == self.drawn_current);
        let seed: Vec<_> = match from {
            Some(from) => from.pages.iter().map(|p| p.shown.clone()).collect(),
            None => vec![None; self.ed.view.pages.len()],
        };
        let clips: Vec<_> = from.map_or_else(Vec::new, |from| {
            from.clips.iter().filter_map(|(key, t)| Some((*key, t.shown.clone()?))).collect()
        });
        for &id in &ids {
            let pane = match old.iter().position(|p| p.id == id) {
                Some(i) => old.swap_remove(i),
                None => {
                    let pages = seed.iter().map(|s| PageTexture { shown: s.clone(), requested: None }).collect();
                    let clips = clips.iter().map(|(key, s)| (*key, PageTexture { shown: Some(s.clone()), requested: None }));
                    Pane { id, pages, clips: clips.collect(), ..Default::default() }
                }
            };
            self.panes.push(pane);
        }
        for gone in old {
            for (page, pt) in gone.pages.iter().enumerate() {
                if pt.requested.is_some() {
                    let _ = self.worker.tx.send(Request::Cancel { window: gone.id, page });
                }
            }
            for (&clip, t) in &gone.clips {
                if t.requested.is_some() {
                    let _ = self.worker.tx.send(Request::CancelClip { window: gone.id, clip });
                }
            }
        }
    }

    /// Asks for the pages each window shows or soon may to be rendered
    /// at its zoom, the current window's first, unless another window has
    /// them at that zoom already, and frees those far off. Says whether it
    /// took any from another window, which are seen once drawn again.
    fn request_renders(&mut self, dpr: f32) -> bool {
        // None before the document opens.
        if self.panes.len() != self.ed.window_count() {
            return false;
        }
        let current = self.ed.current_window();
        let order = std::iter::once(current).chain((0..self.panes.len()).filter(|&i| i != current));
        let mut took = false;
        for i in order {
            if self.ed.window_on_canvas(i) {
                request_clip_renders(&self.worker, &self.ed, i, &mut self.panes[i], dpr);
                continue;
            }
            // Out of the others while it looks in them.
            let mut pane = std::mem::take(&mut self.panes[i]);
            let others = &self.panes;
            let elsewhere = |page: usize, scale: f32| {
                others.iter().find_map(|p| match &p.pages.get(page)?.shown {
                    Some((tex, s)) if *s == scale => Some(tex.clone()),
                    _ => None,
                })
            };
            took |= request_pane_renders(&self.worker, self.ed.window_view(i), &mut pane, dpr, elsewhere);
            self.panes[i] = pane;
        }
        took
    }

    /// Draws window `i`'s pages and what is over them as seen as `drawn`, blurred
    /// from there back to `trail`, each page where its glide to a new
    /// layout has it, and over everything the cursor at its corners, with
    /// its page, blurred with the pages and as opaque as it is shown, over
    /// the trail it leaves back to the corners of its end.
    #[allow(clippy::too_many_arguments)]
    fn draw_pages(
        &self,
        i: usize,
        painter: &egui::Painter,
        area: egui::Rect,
        ppp: f32,
        drawn: Drawn,
        trail: Drawn,
        cursor: Option<([Vec2; 4], Option<[Vec2; 4]>, f32)>,
    ) {
        let pane = &self.panes[i];
        let (view, moved) = (self.ed.window_view(i), &pane.page_glide);
        let screen = |d: Drawn| screen(area, d);
        // How far the pages move on the screen at most, at a corner.
        let span = ((trail.center - drawn.center).length() + moved.span()) * drawn.scale
            + (trail.scale / drawn.scale - 1.0).abs() * area.size().length() / 2.0;
        let count = |span: f32| ((span * ppp / BLUR_STEP).ceil() as usize).clamp(1, MAX_BLUR_SAMPLES);
        let samples = count(span);
        let page_times = blur_times(drawn, trail, samples);
        let overlay_times = blur_times(drawn, trail, samples.min(MAX_OVERLAY_SAMPLES));
        let highlight_times = blur_times(drawn, trail, samples.min(MAX_HIGHLIGHT_SAMPLES));
        for (k, &(d, t)) in page_times.iter().enumerate() {
            // Each time over the ones before by 1/(k+1), so all weigh the same.
            let tint = Color32::WHITE.gamma_multiply(1.0 / (k + 1) as f32);
            let to_screen = screen(d);
            // The background where no page is drawn, each time as the pages
            // are, so that the edges of pages blur on both sides.
            let (mut bare, background) = (egui::Mesh::default(), BACKGROUND.gamma_multiply(1.0 / (k + 1) as f32));
            let mut drawn_at = Vec::new();
            for (page, pt) in pane.pages.iter().enumerate().filter(|&(page, _)| view.laid_out(page)) {
                let (r, off) = (view.page_rect(page), moved.offset(page, t));
                let rect = egui::Rect::from_two_pos(to_screen(r.min + off), to_screen(r.max + off));
                if !rect.intersects(area) {
                    continue;
                }
                let at = match &pt.shown {
                    Some((tex, scale)) => {
                        let uv = egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                        let at = page_image_rect(rect, tex.size(), *scale, view.zoom * d.scale * ppp, ppp);
                        painter.image(tex.id(), at, uv, tint);
                        at
                    }
                    None => {
                        painter.rect_filled(rect, 0.0, tint);
                        rect
                    }
                };
                drawn_at.push(at);
            }
            if samples > 1 {
                for r in bare_rects(area, &drawn_at) {
                    bare.add_colored_rect(r, background);
                }
            }
            if !bare.is_empty() {
                painter.add(bare);
            }
        }
        // What is over a page going to a new layout is shown wherever the
        // page is drawn, as far as that is from where it goes.
        let reach = moved.reach();
        let wider = |d: Drawn| Drawn { scale: d.scale / (1.0 + 2.0 * reach * d.scale / view.size.min_element()), ..d };
        let shapes = self.ed.window_shapes(i, wider(drawn), wider(trail));
        let place = |d: Drawn, t: f32, page: usize, p: Vec2| screen(d)(view.to_world(page, p) + moved.offset(page, t));
        draw_shapes(painter, shapes, view.zoom, &overlay_times, &highlight_times, place, |_| None);
        if let Some(cursor) = cursor {
            let page = self.ed.cursor.page;
            draw_cursor(painter, cursor, drawn, &overlay_times, |d, t, w| screen(d)(w + moved.offset(page, t)));
        }
    }

    /// The corners of the cursor shown, in world positions of what the
    /// current window shows.
    fn cursor_corners(&self) -> Option<[Vec2; 4]> {
        self.ed.cursor_corners()
    }

    /// Draws window `i`'s canvas and what is over it as seen as `drawn`,
    /// blurred from there back to `trail`, and over everything the
    /// cursor, as `draw_pages` draws the pages.
    #[allow(clippy::too_many_arguments)]
    fn draw_canvas(
        &self,
        i: usize,
        painter: &egui::Painter,
        area: egui::Rect,
        ppp: f32,
        drawn: Drawn,
        trail: Drawn,
        cursor: Option<([Vec2; 4], Option<[Vec2; 4]>, f32)>,
    ) {
        let view = self.ed.window_canvas_view(i);
        painter.rect_filled(area, 0.0, PAPER);
        draw_paper_dots(painter, area, view, drawn);
        let span = (trail.center - drawn.center).length() * drawn.scale
            + (trail.scale / drawn.scale - 1.0).abs() * area.size().length() / 2.0;
        let samples = ((span * ppp / BLUR_STEP).ceil() as usize).clamp(1, MAX_OVERLAY_SAMPLES);
        let overlay_times = blur_times(drawn, trail, samples);
        let highlight_times = blur_times(drawn, trail, samples.min(MAX_HIGHLIGHT_SAMPLES));
        let shapes = self.ed.window_shapes(i, drawn, trail);
        let place = |d: Drawn, _: f32, _: usize, p: Vec2| screen(area, d)(view.canvas_to_world(p));
        let clips = &self.panes[i].clips;
        // Until rendered at the size it is, any render of the area, which
        // is stretched over it.
        let shown = |t: &PageTexture| t.shown.as_ref().map(|(tex, scale)| (tex.id(), tex.size(), *scale));
        let image = |key: ClipKey| {
            let alike = || clips.iter().filter(|(k, _)| k.area() == key.area()).find_map(|(_, t)| shown(t));
            clips.get(&key).and_then(shown).or_else(alike)
        };
        draw_shapes(painter, shapes, view.zoom, &overlay_times, &highlight_times, place, image);
        if let Some(cursor) = cursor {
            draw_cursor(painter, cursor, drawn, &overlay_times, |d, _, w| screen(area, d)(w));
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        let (left, right) = self.ed.status();
        let font = FontId::monospace(STATUS_FONT);
        let rect = ui.max_rect();
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, STATUS_BACKGROUND);
        let mid = rect.left_center() + egui::vec2(8.0, 0.0);
        let shown = painter.text(mid, Align2::LEFT_CENTER, left.clone(), font.clone(), STATUS_TEXT);
        // Only on the command line, as elsewhere keys are commands, which
        // an input method would take. What it composes is underlined, and
        // what it offers goes below the status, by it.
        if let Some(preedit) = self.ed.line_preedit() {
            let typed = left[..left.len() - preedit.len()].to_owned();
            let start = shown.left() + painter.layout_no_wrap(typed, font.clone(), STATUS_TEXT).rect.width();
            if !preedit.is_empty() {
                let y = shown.bottom();
                painter.line_segment([egui::pos2(start, y), egui::pos2(shown.right(), y)], Stroke::new(1.0, STATUS_TEXT));
            }
            let cursor_rect = egui::Rect::from_x_y_ranges(start..=start, rect.y_range());
            let purpose = egui::IMEPurpose::Normal;
            let ime = egui::output::IMEOutput { purpose, rect, cursor_rect, should_interrupt_composition: false };
            ui.ctx().output_mut(|o| o.ime = Some(ime));
        }
        let end = rect.right_center() - egui::vec2(8.0, 0.0);
        painter.text(end, Align2::RIGHT_CENTER, right, font, STATUS_TEXT);
    }

    /// Draws window `i`'s status line over `rect`: where it is in the
    /// document, standing out for the current window, cut off where the
    /// window is too narrow for it.
    fn window_status(&self, painter: &egui::Painter, rect: egui::Rect, i: usize) {
        let current = i == self.ed.current_window();
        let (background, ink) =
            if current { (STATUS_TEXT, STATUS_BACKGROUND) } else { (STATUS_BACKGROUND, WINDOW_STATUS_DIM) };
        let painter = painter.with_clip_rect(rect);
        painter.rect_filled(rect, 0.0, background);
        let end = rect.right_center() - egui::vec2(8.0, 0.0);
        painter.text(end, Align2::RIGHT_CENTER, self.ed.window_ruler(i), FontId::monospace(WINDOW_STATUS_FONT), ink);
    }

    /// Draws each window in `area`: its pages, and once the screen is
    /// split, its status line below them and a line right of those beside
    /// others, at whole pixels. The current window's pages shake by
    /// `shake` and show the cursor.
    fn draw_windows(&mut self, ui: &egui::Ui, area: egui::Rect, ppp: f32, shake: f32) {
        // At most 0.1 s, as egui suggests, so that after a stalled frame
        // a glide goes on rather than landing at once.
        let (dt, time) = ui.input(|i| (i.stable_dt.min(0.1), i.time));
        let split = self.ed.window_count() > 1;
        let whole = Rect { min: Vec2::new(area.min.x, area.min.y), max: Vec2::new(area.max.x, area.max.y) };
        let snap = |x: f32| (x * ppp).round() / ppp;
        let (mut moving, mut wake) = (self.shake.moving(), None);
        self.areas.clear();
        for (i, r) in self.ed.window_rects(whole) {
            let snapped = |p: Vec2| Pos2::new(snap(p.x), snap(p.y));
            let frame = egui::Rect::from_min_max(snapped(r.min), snapped(r.max));
            let mut pages = frame;
            if split {
                // A window too small for them is all line, rather than
                // drawn over the windows beside it.
                if frame.right() < area.right() - 0.5 {
                    pages.max.x = (frame.right() - SEPARATOR).max(frame.left());
                    let line = egui::Rect::from_x_y_ranges(pages.right()..=frame.right(), frame.y_range());
                    ui.painter().rect_filled(line, 0.0, STATUS_BACKGROUND);
                }
                pages.max.y = (frame.bottom() - WINDOW_STATUS_HEIGHT).max(frame.top());
                let bar = egui::Rect::from_x_y_ranges(pages.x_range(), pages.bottom()..=frame.bottom());
                self.window_status(ui.painter(), bar, i);
            }
            self.ed.resize_window(i, Vec2::new(pages.width(), pages.height()).max(Vec2::ONE));
            self.areas.push((self.ed.window_id(i), pages));
            let current = i == self.ed.current_window();
            // Only the current window shows the cursor, as in Vim.
            let corners = if current { self.cursor_corners() } else { None };
            let on_canvas = self.ed.window_on_canvas(i);
            let pane = &mut self.panes[i];
            let (view, glide, cursor_trail) = match on_canvas {
                true => (self.ed.window_canvas_view(i), &mut pane.canvas_glide, &mut pane.canvas_cursor),
                false => (self.ed.window_view(i), &mut pane.glide, &mut pane.cursor),
            };
            let drawn = glide.step(view, dt);
            if !on_canvas {
                pane.page_glide.step(view, drawn, dt);
                moving |= pane.page_glide.moving(view);
            }
            let end = cursor_trail.step(view, corners, dt);
            moving |= glide.moving(view) || cursor_trail.moving(corners);
            let trail = glide.trail(drawn);
            let mut cursor = None;
            if current {
                // The overview of keys all but hides the cursor, which stays
                // shown under it rather than wake the viewer to blink unseen.
                let seen = corners.filter(|_| !self.ed.help_shown());
                let (shown, change) = self.blink.step(seen, time);
                wake = change;
                cursor = corners.map(|c| (c, end, shown));
            }
            // Shaken all together, so not blurred.
            let by = if current { shake } else { 0.0 };
            let shaken = |d: Drawn| Drawn { center: d.center - Vec2::new(by / d.scale, 0.0), ..d };
            // Only while a note is written, in its window: in the other
            // modes keys are commands, which an input method would take.
            let composing = match on_canvas {
                true => self.ed.canvas_composing().map(|(rect, x)| (None, rect, x)),
                false => self.ed.composing().map(|(page, rect, x)| (Some(page), rect, x)),
            };
            if let Some((page, rect, x)) = composing.filter(|_| current) {
                let to_screen = |p: Vec2| {
                    screen(pages, shaken(drawn))(page.map_or_else(|| view.canvas_to_world(p), |page| view.to_world(page, p)))
                };
                let rect = egui::Rect::from_two_pos(to_screen(rect.min), to_screen(rect.max));
                // What it offers goes below the note, by where it composes.
                let x = to_screen(Vec2::new(x, 0.0)).x;
                let cursor_rect = egui::Rect::from_x_y_ranges(x..=x, rect.y_range());
                let purpose = egui::IMEPurpose::Normal;
                let ime = egui::output::IMEOutput { purpose, rect, cursor_rect, should_interrupt_composition: false };
                ui.ctx().output_mut(|o| o.ime = Some(ime));
            }
            if on_canvas {
                self.draw_canvas(i, &ui.painter_at(pages), pages, ppp, shaken(drawn), shaken(trail), cursor);
            } else {
                self.draw_pages(i, &ui.painter_at(pages), pages, ppp, shaken(drawn), shaken(trail), cursor);
            }
        }
        if moving {
            ui.ctx().request_repaint();
        } else if let Some(t) = wake {
            // Each frame as it fades.
            ui.ctx().request_repaint_after_secs(t as f32);
        }
        self.drawn_current = self.ed.window_id(self.ed.current_window());
    }
}

impl eframe::App for Viewer {
    /// Also runs while the window is hidden, unlike `ui`.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Closing the window from outside, or with egui's shortcut.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && !self.ed.may_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_worker(&ctx);
        self.keyboard(&ctx);
        self.pointer(&ctx);
        #[cfg(feature = "e2e")]
        e2e::step(self, &ctx);
        // Whether refused by a key or not, as when a write fails.
        if self.ed.refused != self.refused {
            self.refused = self.ed.refused;
            self.shake.start(ctx.input(|i| i.time));
        }

        egui::Panel::bottom("status").exact_size(STATUS_HEIGHT).frame(egui::Frame::NONE).show(ui, |ui| {
            self.status_bar(ui);
        });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let area = ui.max_rect();
            ui.painter().rect_filled(area, 0.0, BACKGROUND);
            if self.ed.view.is_empty() {
                return;
            }
            self.sync_panes();
            // By whole pixels, as page images are drawn at whole pixels but
            // what is over them is not, so that the cursor stays on its glyph.
            let ppp = ui.ctx().pixels_per_point();
            let shake = self.shake.step(ui.input(|i| i.time)).map_or(0.0, |x| (x * ppp).round() / ppp);
            self.draw_windows(ui, area, ppp, shake);
            if self.ed.help_shown() {
                draw_help(&mut self.ed, &ui.painter_at(area), area);
            }
        });
        if self.request_renders(ctx.pixels_per_point()) {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_fills_around_pages_wherever_they_are() {
        let area = egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0));
        let rect = |x0, y0, x1, y1| egui::Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
        // Side by side, one off the left edge, and one below them.
        let pages = [rect(-20.0, 10.0, 30.0, 50.0), rect(40.0, 20.0, 90.0, 60.0), rect(20.0, 70.0, 60.0, 130.0)];
        let bare = bare_rects(area, &pages);
        for x in 0..100 {
            for y in 0..100 {
                let p = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                let covers = bare.iter().chain(&pages).filter(|r| r.contains(p)).count();
                assert_eq!(covers, 1, "{p:?}");
            }
        }
        assert!(bare.iter().all(|r| area.contains_rect(*r)));
    }

    /// The texts the overview draws over `area` at `ppp` pixels per point,
    /// and where, scrolled to `scroll`, which it keeps in range.
    fn help_texts(ctx: &egui::Context, area: egui::Rect, ppp: f32, scroll: &mut usize) -> Vec<(egui::Rect, String)> {
        let mut input = egui::RawInput::default();
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let mut ed = Editor::default();
        ed.help_scroll = *scroll;
        let mut out = ctx.run_ui(input, |ui| draw_help(&mut ed, &ui.painter_at(area), area));
        out.textures_delta.clear();
        *scroll = ed.help_scroll;
        let texts = out.shapes.into_iter().filter_map(|s| match s.shape {
            EShape::Text(t) => Some((t.galley.rect.translate(t.pos.to_vec2()), t.galley.text().to_owned())),
            _ => None,
        });
        texts.collect()
    }

    #[test]
    fn help_shows_every_key_inside_the_window() {
        let entries: Vec<&str> = help::SECTIONS.iter().flat_map(|s| s.keys).map(|k| k.1).collect();
        let ctx = egui::Context::default();
        for (w, h) in [(1600.0, 1000.0), (1280.0, 800.0), (700.0, 500.0), (560.0, 300.0)] {
            for ppp in [1.0, 1.5] {
                let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h));
                let at = format!("{w}x{h} at {ppp}");
                let mut end = usize::MAX;
                help_texts(&ctx, area, ppp, &mut end);
                let mut seen = Vec::new();
                let mut bottom = Vec::new();
                for scroll in 0..=end {
                    let mut kept = scroll;
                    let texts = help_texts(&ctx, area, ppp, &mut kept);
                    assert_eq!(kept, scroll, "{at}");
                    for (i, (r, t)) in texts.iter().enumerate() {
                        assert!(area.shrink(HELP_MARGIN - 0.5).contains_rect(*r), "{at}: {t:?} at {r:?}");
                        if let Some((_, u)) = texts[..i].iter().find(|(q, _)| q.intersects(*r)) {
                            panic!("{at}: {t:?} overlaps {u:?}");
                        }
                        // Whole pixels below the title, so evenly spaced.
                        let below = (r.top() - texts[0].0.top()) * ppp;
                        assert!((below - below.round()).abs() < 1e-3, "{at}: {t:?} {below} pixels down");
                    }
                    bottom.push(texts.iter().map(|(r, _)| r.top()).fold(0.0, f32::max));
                    seen.extend(texts.into_iter().map(|(_, t)| t));
                }
                assert!(entries.iter().all(|e| seen.iter().any(|t| t == e)), "{at}: an entry never shows");
                // At the end the last row is in the lowest place, as the row
                // before it was one row back, rather than above empty places.
                if let [.., before, last] = bottom[..] {
                    assert_eq!(before, last, "{at}");
                }
                // A large window shows everything at once.
                assert_eq!(end == 0, w >= 1600.0, "{at}: {end}");
            }
        }
    }

    #[test]
    fn help_says_how_to_close_in_narrow_windows() {
        // Narrower than a column, the entries are cut off, but the hint
        // moves in to stay on screen, without running into the title.
        let ctx = egui::Context::default();
        for w in [400.0, 300.0] {
            let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(w, 500.0));
            let texts = help_texts(&ctx, area, 1.0, &mut 0);
            let at = |s: &str| texts.iter().find(|t| t.1.starts_with(s)).unwrap().0;
            let (title, hint) = (at(help::TITLE), at(help::HINT_SCROLL));
            assert!(!title.intersects(hint), "{w}: {title:?} {hint:?}");
            if w == 400.0 {
                assert!(area.shrink(HELP_MARGIN - 0.5).contains_rect(hint), "{w}: {hint:?}");
            }
        }
    }

    #[test]
    fn help_says_where_it_is_scrolled_to() {
        let ctx = egui::Context::default();
        let hint = |w, h, mut scroll| {
            let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h));
            let texts = help_texts(&ctx, area, 1.0, &mut scroll);
            let beside_title = texts.iter().find(|t| t.0.top() == texts[0].0.top() && t.1 != help::TITLE);
            (beside_title.unwrap().1.clone(), scroll)
        };
        assert_eq!(hint(1600.0, 1000.0, usize::MAX).0, help::HINT);
        let (bottom, end) = hint(700.0, 500.0, usize::MAX);
        assert_eq!(bottom, format!("{}   Bot", help::HINT_SCROLL));
        assert_eq!(hint(700.0, 500.0, 0).0, format!("{}   Top", help::HINT_SCROLL));
        let half = hint(700.0, 500.0, end / 2).0;
        let percent = half.strip_prefix(help::HINT_SCROLL).and_then(|p| p.trim().strip_suffix('%'));
        assert!(percent.and_then(|p| p.parse().ok()).is_some_and(|p: usize| (40..=60).contains(&p)), "{half:?}");
    }

    #[test]
    fn starts_vulkan_alone() {
        // If egui set up wgpu otherwise, OpenGL would come back unnoticed.
        let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = wgpu_options(Gpu::Vulkan).wgpu_setup else {
            panic!("egui does not create the wgpu instance");
        };
        assert_eq!(setup.instance_descriptor.backends, eframe::wgpu::Backends::VULKAN);
    }

    #[test]
    fn falls_back_from_vulkan_only_before_starting() {
        let wgpu = || eframe::Error::Wgpu(eframe::egui_wgpu::WgpuError::NoSurfaceFormatsAvailable);
        assert!(fall_back(Gpu::Vulkan, false, &wgpu()));
        // WGPU_BACKEND chose, or this already was the second try.
        assert!(!fall_back(Gpu::Default, false, &wgpu()));
        // Opening the window again would open the document again.
        assert!(!fall_back(Gpu::Vulkan, true, &wgpu()));
        assert!(!fall_back(Gpu::Vulkan, false, &eframe::Error::AppCreation("no".into())));
        assert!(fall_back(Gpu::Vulkan, false, &eframe::Error::AppCreation(Box::new(OnCpu))));
        assert!(!fall_back(Gpu::Default, false, &eframe::Error::AppCreation(Box::new(OnCpu))));
    }

    /// A viewer of one page with no worker behind it.
    fn viewer() -> Viewer {
        let (tx, _) = std::sync::mpsc::channel();
        let (_, rx) = std::sync::mpsc::channel();
        Viewer {
            ed: Editor::default(),
            worker: Worker { tx, rx: Mutex::new(rx) },
            opened: true,
            quitting: false,
            panes: vec![Pane::new(0, 1)],
            drawn_current: 0,
            areas: Vec::new(),
            held: None,
            selecting: None,
            fling: Fling::default(),
            zoom_pace: Pace::default(),
            wheel_pace: Pace::default(),
            blink: Blink::default(),
            shake: Shake::default(),
            refused: 0,
            failure: Arc::default(),
            #[cfg(feature = "e2e")]
            script: None,
        }
    }

    /// A viewer as `viewer`, 800 by 600, with the cursor on the one glyph
    /// of its page's text.
    fn viewer_on_a_glyph() -> Viewer {
        let mut v = viewer();
        let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page], Vec::new(), Vec::new(), Vec2::new(800.0, 600.0));
        let p = |x, y| Vec2::new(x, y);
        let quad = crate::text::Quad { ul: p(50.0, 100.0), ur: p(56.0, 100.0), ll: p(50.0, 110.0), lr: p(56.0, 110.0) };
        let mut text = crate::text::PageText::default();
        text.push_line(0, [crate::text::Glyph { c: 'a', quad }]);
        v.ed.set_text(0, text);
        v
    }

    #[test]
    fn a_paste_shows_the_cursor_again_as_a_key_does() {
        // egui hands over Ctrl+V as the text pasted, not as a key.
        let mut v = viewer_on_a_glyph();
        // On the command line, which takes a paste, while the cursor is
        // hidden as it blinks.
        v.ed.key(Key::Char(':'));
        let corners = v.cursor_corners();
        let hidden = (0..1000).map(|i| i as f64 / 100.0).find(|&t| v.blink.step(corners, t).0 == 0.0).unwrap();
        let input = egui::RawInput { time: Some(hidden), events: vec![Event::Paste("1".into())], ..Default::default() };
        let mut out = egui::Context::default().run_ui(input, |ui| v.keyboard(ui.ctx()));
        out.textures_delta.clear();
        assert_eq!(v.ed.status().0, ":1");
        assert_eq!(v.blink.step(corners, hidden).0, 1.0);
    }

    #[test]
    fn ctrl_v_asks_for_the_clipboard_to_paste() {
        let mut v = viewer_on_a_glyph();
        v.ed.key(Key::Char(':'));
        let ctrl_v = Event::Key {
            key: EguiKey::V,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::CTRL,
        };
        let input = egui::RawInput { events: vec![ctrl_v], ..Default::default() };
        let mut out = egui::Context::default().run_ui(input, |ui| v.keyboard(ui.ctx()));
        out.textures_delta.clear();
        let asked = &out.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(asked.contains(&egui::ViewportCommand::RequestPaste), "{asked:?}");
    }

    #[test]
    fn an_input_method_composes_the_command_line_only() {
        use eframe::App;
        let mut v = viewer_on_a_glyph();
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        // What the viewer asks of the input method after a frame given `events`.
        let mut frame_with = |v: &mut Viewer, events: Vec<Event>| {
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0 + STATUS_HEIGHT)));
            let input = egui::RawInput { screen_rect, events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| v.ui(ui, &mut frame));
            out.textures_delta.clear();
            out.platform_output.ime
        };
        let preedit = |text: &str| Event::Ime(ImeEvent::Preedit { text: text.into(), active_range_chars: None });
        // In normal mode keys are commands.
        assert_eq!(frame_with(&mut v, vec![preedit("に")]), None);
        // On the command line, what it offers goes below the status, after
        // what is typed.
        let typed = frame_with(&mut v, vec![Event::Text("/".into())]).unwrap();
        let ime = frame_with(&mut v, vec![preedit("にほん")]).unwrap();
        assert_eq!(ime.rect.bottom(), 600.0 + STATUS_HEIGHT);
        assert_eq!(ime.cursor_rect, typed.cursor_rect);
        assert!(ime.cursor_rect.left() > ime.rect.left() + 8.0);
        assert_eq!(v.ed.status().0, "/にほん");
        // Composed, it comes as keys.
        frame_with(&mut v, vec![Event::Ime(ImeEvent::Commit("日本".into()))]);
        assert_eq!(v.ed.status().0, "/日本");
        let esc = Event::Key {
            key: EguiKey::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(frame_with(&mut v, vec![esc]), None);
    }

    #[test]
    fn only_a_new_composition_shows_the_cursor_again() {
        let mut v = viewer_on_a_glyph();
        v.ed.key(Key::Char('/'));
        let corners = v.cursor_corners();
        let hidden = (0..1000).map(|i| i as f64 / 100.0).find(|&t| v.blink.step(corners, t).0 == 0.0).unwrap();
        // How much the cursor shows, hidden as it blinks, after `text` is
        // composed.
        let shown_after = |v: &mut Viewer, text: &str| {
            let events = vec![Event::Ime(ImeEvent::Preedit { text: text.into(), active_range_chars: None })];
            let input = egui::RawInput { time: Some(hidden), events, ..Default::default() };
            let mut out = egui::Context::default().run_ui(input, |ui| v.keyboard(ui.ctx()));
            out.textures_delta.clear();
            v.blink.step(corners, hidden).0
        };
        // As some input methods send nothing composed, again and again.
        assert_eq!(shown_after(&mut v, ""), 0.0);
        assert_eq!(shown_after(&mut v, "に"), 1.0);
    }

    #[test]
    fn what_is_composed_is_dropped_as_the_window_loses_focus() {
        let mut v = viewer_on_a_glyph();
        v.ed.key(Key::Char('/'));
        v.ed.compose("に");
        let input = egui::RawInput { events: vec![Event::WindowFocused(false)], ..Default::default() };
        let mut out = egui::Context::default().run_ui(input, |ui| v.keyboard(ui.ctx()));
        out.textures_delta.clear();
        assert_eq!(v.ed.status().0, "/");
    }

    #[test]
    fn an_input_method_types_no_line_breaks() {
        // Some commit one, which egui's own text fields drop too.
        let mut v = viewer_on_a_glyph();
        v.ed.key(Key::Char('/'));
        let input = egui::RawInput { events: vec![Event::Ime(ImeEvent::Commit("日本\n".into()))], ..Default::default() };
        let mut out = egui::Context::default().run_ui(input, |ui| v.keyboard(ui.ctx()));
        out.textures_delta.clear();
        assert_eq!(v.ed.status().0, "/日本");
    }

    #[test]
    fn an_input_method_composes_notes_only() {
        use crate::annot::AnnotKind;
        use eframe::App;
        let mut v = viewer_on_a_glyph();
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        // What the viewer asks of the input method after a frame given `events`.
        let mut frame_with = |v: &mut Viewer, events: Vec<Event>| {
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0 + STATUS_HEIGHT)));
            let input = egui::RawInput { screen_rect, events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| v.ui(ui, &mut frame));
            out.textures_delta.clear();
            out.platform_output.ime
        };
        let preedit = |text: &str| Event::Ime(ImeEvent::Preedit { text: text.into(), active_range_chars: None });
        let key = |key: EguiKey| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        // In normal mode, and as a note is placed, keys are commands.
        assert_eq!(frame_with(&mut v, vec![preedit("に")]), None);
        assert_eq!(frame_with(&mut v, vec![Event::Text("i".into())]), None);
        assert_eq!(frame_with(&mut v, vec![key(EguiKey::Enter)]).map(|o| o.purpose), Some(egui::IMEPurpose::Normal));
        frame_with(&mut v, vec![preedit("にほん")]);
        assert_eq!(v.ed.status().0, "-- INSERT -- (Esc to finish)");
        let ime = frame_with(&mut v, vec![Event::Ime(ImeEvent::Commit("日本".into())), preedit("ご")]).unwrap();
        // What it offers goes below the note.
        let (page, note, _) = v.ed.composing().unwrap();
        let on_screen = screen(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)), Drawn::still(v.ed.view.center));
        let bottom = on_screen(v.ed.view.to_world(page, note.max)).y;
        assert!((ime.rect.bottom() - bottom).abs() < 1e-3, "{:?} at {bottom}", ime.rect);
        assert_eq!(ime.cursor_rect.bottom(), ime.rect.bottom());
        assert!(ime.rect.left() < ime.cursor_rect.left() && ime.cursor_rect.left() < ime.rect.right());
        // Only what is committed is kept.
        assert_eq!(frame_with(&mut v, vec![key(EguiKey::Escape)]), None);
        let AnnotKind::Note { text, .. } = &v.ed.annots[0].kind else { panic!() };
        assert_eq!(text, "日本");
    }

    #[test]
    fn the_cursor_blinks_only_where_it_is_seen() {
        use eframe::App;
        let mut v = viewer_on_a_glyph();
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        // How long the viewer sleeps after a frame at `time`.
        let mut sleeps = |v: &mut Viewer, time: f64| {
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0 + STATUS_HEIGHT)));
            let input = egui::RawInput { screen_rect, time: Some(time), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| v.ui(ui, &mut frame));
            out.textures_delta.clear();
            out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };
        // Some way into a fade, from when the cursor is first shown.
        let corners = v.cursor_corners();
        let mut blink = Blink::default();
        let into_fade = |t: &f64| (0.01..0.99).contains(&blink.step(corners, *t).0);
        let fading = (0..1000).map(|i| i as f64 / 100.0).find(into_fade).unwrap();
        // egui repaints at once after its first two frames.
        for _ in 0..2 {
            sleeps(&mut v, 0.0);
        }
        // Not under the overview of keys, however long after a key.
        for k in ":help".chars().map(Key::Char).chain([Key::Enter]) {
            v.press(&ctx, k);
        }
        for t in [0.0, fading, 20.0] {
            assert_eq!(sleeps(&mut v, t), std::time::Duration::MAX, "{t}");
        }
        // Closed, it blinks again from then, each frame as it fades.
        v.press(&ctx, Key::Char('q'));
        sleeps(&mut v, 20.0);
        assert_eq!(sleeps(&mut v, 20.0 + fading), std::time::Duration::ZERO);
    }

    #[test]
    fn a_refused_motion_shakes_the_page_and_the_cursor_together() {
        use eframe::App;
        let mut v = viewer_on_a_glyph();
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        let ppp = 1.5;
        let scale = v.ed.view.zoom * ppp;
        let size = [(600.0 * scale).round() as usize, (800.0 * scale).round() as usize];
        let tex = ctx.load_texture("page", egui::ColorImage::filled(size, Color32::WHITE), TextureOptions::LINEAR);
        v.panes[0].pages[0].shown = Some((tex.clone(), scale));
        // The left of each time the page is drawn in a frame at `time`, and
        // of the cursor, and how long the viewer then sleeps.
        let mut run = |v: &mut Viewer, time: f64| {
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0 + STATUS_HEIGHT)));
            let mut input = egui::RawInput { screen_rect, time: Some(time), ..Default::default() };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
            let mut out = ctx.run_ui(input, |ui| v.ui(ui, &mut frame));
            out.textures_delta.clear();
            let page = out.shapes.iter().filter_map(|s| match &s.shape {
                EShape::Mesh(m) if m.texture_id == tex.id() => Some(m.calc_bounds().left()),
                _ => None,
            });
            let cursor = out.shapes.iter().find_map(|s| match &s.shape {
                EShape::Path(p) => Some(p.points.iter().map(|p| p.x).fold(f32::MAX, f32::min)),
                _ => None,
            });
            let sleep = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            (page.collect::<Vec<_>>(), cursor.unwrap(), sleep)
        };
        for _ in 0..3 {
            run(&mut v, 0.0);
        }
        let (still, cursor, _) = run(&mut v, 0.0);
        v.press(&ctx, Key::Char('h'));
        let mut moved = Vec::new();
        for k in 0..18 {
            let (page, at, sleep) = run(&mut v, k as f64 / 60.0);
            // Drawn once, so sharp, and as far as the cursor on it, by
            // whole pixels, as the page is drawn at whole pixels.
            assert_eq!(page.len(), 1, "{k}");
            let by = page[0] - still[0];
            assert!((by * ppp - (by * ppp).round()).abs() < 1e-3, "{k}: {by}");
            assert!((at - cursor - by).abs() < 1e-3, "{k}: {by} {}", at - cursor);
            assert_eq!(sleep, std::time::Duration::ZERO, "{k}");
            moved.push(by);
        }
        assert!(moved.iter().any(|&x| x > 2.0) && moved.iter().any(|&x| x < -2.0), "{moved:?}");
        // Then where they were, and after the one more frame egui draws,
        // no more frames for it.
        let (page, at, _) = run(&mut v, 0.3);
        assert_eq!((page, at), (still, cursor));
        assert_ne!(run(&mut v, 0.32).2, std::time::Duration::ZERO);
    }

    #[test]
    fn errors_that_come_from_no_key_shake_the_pages_too() {
        use eframe::App;
        let mut v = viewer_on_a_glyph();
        let (tx, rx) = std::sync::mpsc::channel();
        v.worker.rx = Mutex::new(rx);
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        // Whether the pages shake after a frame at `time`, as eframe runs
        // it, asked to close the window or not.
        let mut shakes = |v: &mut Viewer, time: f64, close: bool| {
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0 + STATUS_HEIGHT)));
            let mut input = egui::RawInput { screen_rect, time: Some(time), ..Default::default() };
            if close {
                input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
            }
            let mut out = ctx.run_ui(input, |ui| {
                v.logic(ui.ctx(), &mut frame);
                v.ui(ui, &mut frame);
            });
            out.textures_delta.clear();
            v.shake.moving()
        };
        // A write, which the worker says later is done or has failed.
        tx.send(Response::Saved(Ok((Vec::new(), Vec::new())))).unwrap();
        assert!(!shakes(&mut v, 0.0, false));
        tx.send(Response::Saved(Err("disk full".into()))).unwrap();
        assert!(shakes(&mut v, 0.0, false));
        assert_eq!(v.ed.status().0, "write failed: disk full");
        // Closing the window, as the window manager asks, with an
        // annotation unsaved.
        v.ed.key(Key::Char('v'));
        v.ed.key(Key::Char('s'));
        assert!(!shakes(&mut v, 1.0, false));
        assert!(shakes(&mut v, 1.0, true));
        assert!(v.ed.status().0.starts_with("unsaved annotations"), "{:?}", v.ed.status());
    }

    #[test]
    fn highlights_are_drawn_at_once_between_the_page_and_notes() {
        use crate::annot::{Annot, AnnotKind, NOTE_SIZE};
        let mut v = viewer();
        let quad = |y| {
            let p = |x, y| Vec2::new(x, y);
            crate::text::Quad { ul: p(50.0, y), ur: p(90.0, y), ll: p(50.0, y + 10.0), lr: p(90.0, y + 10.0) }
        };
        let highlight = |y| Annot { page: 0, color: [1.0, 0.9, 0.2], kind: AnnotKind::Highlight { quads: vec![quad(y)] } };
        let note = AnnotKind::Note { at: Vec2::new(60.0, 105.0), width: 20.0, text: "hi".into(), size: NOTE_SIZE, anchor: None };
        // A note listed between highlights still goes over both.
        let annots = vec![highlight(100.0), Annot { page: 0, color: [0.0; 3], kind: note }, highlight(110.0)];
        let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page], annots, Vec::new(), Vec2::new(800.0, 600.0));
        let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let ctx = egui::Context::default();
        // What is drawn, in order: h for a set of highlights, r for a rect,
        // t for text and b for the background beside the page.
        // Drawn as the view is, or moving 40 points down to it.
        let drawn_moving = |v: &Viewer, moved: f32| -> String {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let still = Drawn::still(v.ed.view.center);
                let trail = Drawn::still(v.ed.view.center + Vec2::new(0.0, moved));
                v.draw_pages(0, &ui.painter_at(area), area, 1.0, still, trail, None);
            });
            out.textures_delta.clear();
            let kind = |s: &EShape| match s {
                EShape::Callback(c) => {
                    assert_eq!(c.rect, area);
                    'h'
                }
                EShape::Rect(_) => 'r',
                EShape::Text(_) => 't',
                EShape::Mesh(_) => 'b',
                _ => '?',
            };
            out.shapes.iter().map(|s| kind(&s.shape)).collect()
        };
        let drawn = |v: &Viewer| drawn_moving(v, 0.0);
        // The page, both highlights in one callback, then the note.
        assert_eq!(drawn(&v), "rhrrt");
        // Blurred, the page and the background every 2 pixels of the 40
        // moved and what is over it 8 times, the highlights still at once.
        let over = format!("{}{}{}", "r".repeat(8), "r".repeat(8), "t".repeat(8));
        assert_eq!(drawn_moving(&v, 40.0), format!("{}h{over}", "rb".repeat(20)));
        // Highlights drawn last are drawn too.
        v.ed.annots.remove(1);
        assert_eq!(drawn(&v), "rh");
    }

    #[test]
    fn notes_are_laid_out_at_one_size_as_they_zoom() {
        // egui renders the glyphs of text again for each size it is laid
        // out at.
        use crate::annot::{Annot, AnnotKind, NOTE_SIZE};
        let mut v = viewer();
        let note = AnnotKind::Note { at: Vec2::new(60.0, 105.0), width: 20.0, text: "hi".into(), size: NOTE_SIZE, anchor: None };
        let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page], vec![Annot { page: 0, color: [0.0; 3], kind: note }], Vec::new(), Vec2::new(800.0, 600.0));
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let drawn = Drawn::still(v.ed.view.center);
            let trail = Drawn { scale: 0.9, ..drawn };
            v.draw_pages(0, &ui.painter_at(area), area, 1.0, drawn, trail, None);
        });
        out.textures_delta.clear();
        let texts = out.shapes.iter().filter_map(|s| match &s.shape {
            EShape::Text(t) => Some((t.galley.job.sections[0].format.font_id.size, t.galley.rect.width())),
            _ => None,
        });
        let texts: Vec<(f32, f32)> = texts.collect();
        assert!(texts.len() > 1);
        for (k, &(size, width)) in texts.iter().enumerate() {
            assert_eq!(size, NOTE_SIZE * v.ed.view.zoom);
            // But drawn smaller each time.
            assert!(k == 0 || width < texts[k - 1].1, "{texts:?}");
        }
    }

    #[test]
    fn cursor_trail_fades_out_towards_where_it_was() {
        let quad = |x: f32, y: f32| {
            [(0.0, 0.0), (8.0, 0.0), (8.0, 10.0), (0.0, 10.0)].map(|(dx, dy)| Pos2::new(x + dx, y + dy))
        };
        let red = Color32::RED;
        let alphas = |m: &egui::Mesh| m.vertices[1..].iter().map(|v| v.color.a()).collect::<Vec<_>>();
        // Straight down: a band as wide as the cursor, its two far corners
        // clear and its near ones the cursor's colour.
        let down = trail_mesh(quad(10.0, 100.0), quad(10.0, 20.0), red);
        let mut a = alphas(&down);
        a.sort();
        assert_eq!(a, [0, 0, 255, 255]);
        assert_eq!(down.indices.len(), 4 * 3);
        // Aslant: also the corners of the cursor and of where it was that
        // stick out.
        let aslant = trail_mesh(quad(100.0, 100.0), quad(10.0, 20.0), red);
        assert_eq!(alphas(&aslant).len(), 6);
        let area = |m: &egui::Mesh| {
            let triangle = |t: &[u32]| {
                let [p, q, r] = [0, 1, 2].map(|i| m.vertices[t[i] as usize].pos);
                ((q - p).x * (r - p).y - (q - p).y * (r - p).x).abs() / 2.0
            };
            m.indices.chunks(3).map(triangle).sum::<f32>()
        };
        assert!((area(&down) - 8.0 * 90.0).abs() < 1e-3);
    }

    #[test]
    fn blurred_shapes_show_as_they_would_once() {
        for a in [0.15, 0.45, 1.0] {
            for n in [1, 2, 7, 32] {
                let alphas: Vec<f32> = (0..n).map(|k| blur_alpha(a, k, n)).collect();
                assert!(alphas.iter().all(|alpha| (0.0..=1.0).contains(alpha)), "{a} {n}");
                // All n times at the same place, each weighs a/n in what
                // shows: what it draws, less what the ones after it cover.
                for k in 0..n {
                    let weight = alphas[k + 1..].iter().fold(alphas[k], |w, alpha| w * (1.0 - alpha));
                    assert!((weight - a / n as f32).abs() < 1e-5, "{a} {k} {n}: {weight}");
                }
            }
        }
    }

    #[test]
    fn the_background_is_blurred_with_the_pages() {
        // Where no page is drawn some time, the background is drawn that
        // time instead: between the pages and beside them.
        let mut v = viewer();
        v.panes[0].pages.push(PageTexture::default());
        let page = crate::pdf::PageInfo { size: Vec2::new(500.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page; 2], Vec::new(), Vec::new(), Vec2::new(800.0, 600.0));
        v.ed.view.set_zoom(1.0);
        v.ed.view.center.y = v.ed.view.page_rect(0).min.y;
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(Pos2::new(0.0, 10.0), egui::vec2(800.0, 600.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let drawn = Drawn::still(v.ed.view.center);
            let trail = Drawn::still(v.ed.view.center + Vec2::new(0.0, 40.0));
            v.draw_pages(0, &ui.painter_at(area), area, 1.0, drawn, trail, None);
        });
        out.textures_delta.clear();
        // What each time covers: the pages, then the background.
        let mut times = vec![Vec::new()];
        for s in &out.shapes {
            match &s.shape {
                EShape::Rect(r) => times.last_mut().unwrap().push(r.rect),
                EShape::Mesh(m) => {
                    let corners = m.vertices.chunks(4).map(|q| q.iter().map(|v| v.pos).collect::<Vec<_>>());
                    times.last_mut().unwrap().extend(corners.map(|c| egui::Rect::from_points(&c)));
                    times.push(Vec::new());
                }
                _ => {}
            }
        }
        assert_eq!(times.pop(), Some(Vec::new()));
        assert_eq!(times.len(), 20);
        for rects in &times {
            // The area, each place once.
            let covered: f32 = rects.iter().map(|r| r.intersect(area).area()).sum();
            assert!((covered - area.area()).abs() < 1e-2, "{covered} {rects:?}");
            for (i, r) in rects.iter().enumerate() {
                assert!(rects[..i].iter().all(|q| !q.intersect(*r).is_positive()), "{rects:?}");
            }
        }
    }

    #[test]
    fn pages_are_drawn_from_where_they_were_to_a_new_layout() {
        let mut v = viewer();
        v.panes[0].pages.push(PageTexture::default());
        let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page; 2], Vec::new(), Vec::new(), Vec2::new(800.0, 600.0));
        v.ed.view.set_zoom(0.5);
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        // The pages drawn in a frame `dt` seconds on, as the app draws it,
        // with each time drawn of the first.
        let frame = |v: &mut Viewer, dt: f32| {
            let drawn = v.panes[0].glide.step(&v.ed.view, dt);
            v.panes[0].page_glide.step(&v.ed.view, drawn, dt);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                v.draw_pages(0, &ui.painter_at(area), area, 1.0, drawn, v.panes[0].glide.trail(drawn), None);
            });
            out.textures_delta.clear();
            let rects = out.shapes.iter().filter_map(|s| if let EShape::Rect(r) = &s.shape { Some(r.rect) } else { None });
            rects.collect::<Vec<_>>()
        };
        // Where the view puts each page.
        let placed = |v: &Viewer| {
            let (view, r) = (&v.ed.view, |p| v.ed.view.page_rect(p));
            [0, 1].map(|p| egui::Rect::from_min_max(
                Pos2::new(r(p).min.x - view.center.x + 400.0, view.center.y - r(p).max.y + 300.0),
                Pos2::new(r(p).max.x - view.center.x + 400.0, view.center.y - r(p).min.y + 300.0),
            ))
        };
        let before = frame(&mut v, 0.0);
        assert_eq!(before, placed(&v));
        for k in ":layout h".chars().map(Key::Char).chain([Key::Enter]) {
            v.ed.key(k);
        }
        assert_ne!(placed(&v), [before[0], before[1]]);
        // Where they were, then blurred on the way.
        let rects = frame(&mut v, 0.0);
        assert!(rects.iter().zip(&before).all(|(a, b)| (a.min - b.min).length() < 1e-3), "{rects:?} {before:?}");
        assert!(frame(&mut v, 0.016).len() > 2);
        for _ in 0..60 {
            frame(&mut v, 0.016);
        }
        // Then where they go, sharp.
        assert_eq!(frame(&mut v, 0.016), placed(&v));
    }

    #[test]
    fn pages_nearest_the_middle_of_the_screen_are_rendered_first() {
        let mut v = viewer();
        let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page; 9], Vec::new(), Vec::new(), Vec2::new(800.0, 600.0));
        v.panes[0].pages = (0..9).map(|_| PageTexture::default()).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        v.worker.tx = tx;
        // 0 1 2
        // 3 4 5
        // 6 7 8
        v.ed.key(Key::Char(':'));
        for k in "layout 3".chars().map(Key::Char).chain([Key::Enter]) {
            v.ed.key(k);
        }
        v.ed.view.center = v.ed.view.page_rect(4).center();
        v.request_renders(1.0);
        let rendered = rx.try_iter().filter_map(|r| match r {
            Request::Render { page, .. } => Some(page),
            _ => None,
        });
        // The middle, then beside it, above and below, and the corners.
        let mut pages: Vec<usize> = rendered.collect();
        for group in [1..3, 3..5, 5..9] {
            pages[group].sort();
        }
        assert_eq!(pages, [4, 3, 5, 1, 7, 0, 2, 6, 8]);
    }

    #[test]
    fn textures_are_kept_further_above_and_below_than_beside() {
        use crate::layout::Layout;
        let ctx = egui::Context::default();
        let tex = ctx.load_texture("page", egui::ColorImage::filled([1, 1], Color32::WHITE), TextureOptions::LINEAR);
        // At 50%, pages are 306 pixels apart across and 406 down, and the
        // screen 800 by 600.
        for (layout, kept, freed) in [(Layout::horizontal(13), 10, 11), (Layout::vertical(13), 9, 10)] {
            let mut v = viewer();
            let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
            v.ed.open(vec![page; 13], Vec::new(), Vec::new(), Vec2::new(800.0, 600.0));
            let shown = || PageTexture { shown: Some((tex.clone(), 0.5)), requested: None };
            v.panes[0].pages = (0..13).map(|_| shown()).collect();
            v.ed.view.set_layout(layout);
            v.ed.view.set_zoom(0.5);
            v.ed.view.center = v.ed.view.page_rect(5).center();
            v.request_renders(1.0);
            let pages = &v.panes[0].pages;
            assert!(pages[kept].shown.is_some() && pages[freed].shown.is_none(), "{kept} {freed}");
        }
    }

    #[test]
    fn page_images_zoom_with_each_time_they_are_drawn() {
        // Landing from a zoom, the first time is drawn at the zoom the
        // page is rendered at, and the others smaller.
        let mut v = viewer();
        let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page], Vec::new(), Vec::new(), Vec2::new(800.0, 600.0));
        let ctx = egui::Context::default();
        let scale = v.ed.view.zoom;
        let size = [(600.0 * scale).round() as usize, (800.0 * scale).round() as usize];
        let image = egui::ColorImage::filled(size, Color32::WHITE);
        let tex = ctx.load_texture("page", image, TextureOptions::LINEAR);
        v.panes[0].pages[0].shown = Some((tex.clone(), scale));
        let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let drawn = Drawn::still(v.ed.view.center);
            let trail = Drawn { scale: 0.9, ..drawn };
            v.draw_pages(0, &ui.painter_at(area), area, 1.0, drawn, trail, None);
        });
        out.textures_delta.clear();
        let widths = out.shapes.iter().filter_map(|s| match &s.shape {
            EShape::Mesh(m) if m.texture_id == tex.id() => Some(m.calc_bounds().width()),
            _ => None,
        });
        let widths: Vec<f32> = widths.collect();
        assert!(widths.len() > 1);
        assert_eq!(widths[0], size[0] as f32);
        for (k, w) in widths.iter().enumerate().skip(1) {
            assert!(*w < widths[k - 1], "{widths:?}");
        }
    }

    #[test]
    fn windows_share_the_screen_and_render_at_their_own_zoom() {
        use eframe::App;
        let mut v = viewer_on_a_glyph();
        let (tx, rx) = std::sync::mpsc::channel();
        v.worker.tx = tx;
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        v.worker.rx = Mutex::new(done_rx);
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        let mut run = |v: &mut Viewer| {
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0 + STATUS_HEIGHT)));
            let input = egui::RawInput { screen_rect, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| v.ui(ui, &mut frame));
            out.textures_delta.clear();
            out.shapes
        };
        run(&mut v);
        let rendered = |rx: &std::sync::mpsc::Receiver<Request>| {
            let r = rx.try_iter().filter_map(|r| match r {
                Request::Render { window, page, scale } => Some((window, page, scale)),
                _ => None,
            });
            r.collect::<Vec<_>>()
        };
        assert_eq!(rendered(&rx), [(0, 0, v.ed.view.zoom)]);
        let image = || egui::ColorImage::filled([1, 1], Color32::WHITE);
        done_tx.send(Response::Rendered { window: 0, page: 0, scale: v.ed.view.zoom, image: image() }).unwrap();
        run(&mut v);
        for k in ":vs".chars().map(Key::Char).chain([Key::Enter]) {
            v.press(&ctx, k);
        }
        run(&mut v);
        // Side by side, with a line between, and a status line below each.
        let sizes = [0, 1].map(|i| v.ed.window_view(i).size);
        assert_eq!(sizes, [Vec2::new(400.0, 580.0), Vec2::new(400.0 - SEPARATOR, 580.0)]);
        // The new one, on the left, starts with the pages of the other, as
        // they are at its zoom, rather than render them again.
        assert_eq!(v.panes.iter().map(|p| p.id).collect::<Vec<_>>(), [0, 1]);
        assert!(rendered(&rx).is_empty());
        v.press(&ctx, Key::Char('+'));
        run(&mut v);
        let zoom = v.ed.view.zoom;
        assert_eq!(rendered(&rx), [(1, 0, zoom)]);
        // What is rendered goes to the window it is for.
        done_tx.send(Response::Rendered { window: 1, page: 0, scale: zoom, image: image() }).unwrap();
        run(&mut v);
        let scales = v.panes.iter().map(|p| p.pages[0].shown.as_ref().map(|s| s.1)).collect::<Vec<_>>();
        assert_eq!(scales, [Some(v.ed.window_view(0).zoom), Some(zoom)]);
        // Closed, its renders still to come are cancelled.
        v.press(&ctx, Key::Char('+'));
        run(&mut v);
        rendered(&rx);
        for k in ":q".chars().map(Key::Char).chain([Key::Enter]) {
            v.press(&ctx, k);
        }
        run(&mut v);
        assert_eq!(v.panes.len(), 1);
        let cancelled = rx.try_iter().any(|r| matches!(r, Request::Cancel { window: 1, page: 0 }));
        assert!(cancelled);
        assert_eq!(v.ed.window_view(0).size, Vec2::new(800.0, 600.0));
    }

    #[test]
    fn windows_at_one_zoom_render_a_page_once() {
        use eframe::App;
        let mut v = viewer();
        let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page; 12], Vec::new(), Vec::new(), Vec2::new(800.0, 600.0));
        v.panes = vec![Pane::new(0, 12)];
        let (tx, rx) = std::sync::mpsc::channel();
        v.worker.tx = tx;
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        v.worker.rx = Mutex::new(done_rx);
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        // A frame `h` high at `ppp` pixels per point, what it asks of the
        // worker, and how long the viewer then sleeps.
        let mut run = |v: &mut Viewer, h: f32, ppp: f32| {
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, h + STATUS_HEIGHT)));
            let mut input = egui::RawInput { screen_rect, ..Default::default() };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
            let mut out = ctx.run_ui(input, |ui| v.ui(ui, &mut frame));
            out.textures_delta.clear();
            (rx.try_iter().collect::<Vec<_>>(), out.viewport_output[&egui::ViewportId::ROOT].repaint_delay)
        };
        // Renders what is asked for `window`, or for any.
        let render = |asked: &[Request], window: Option<u64>| {
            let mut n = 0;
            for r in asked {
                if let &Request::Render { window: w, page, scale } = r
                    && window.is_none_or(|x| x == w)
                {
                    let image = egui::ColorImage::filled([1, 1], Color32::WHITE);
                    done_tx.send(Response::Rendered { window: w, page, scale, image }).unwrap();
                    n += 1;
                }
            }
            n
        };
        let (asked, _) = run(&mut v, 600.0, 1.0);
        render(&asked, None);
        for k in ":sp".chars().map(Key::Char).chain([Key::Enter]) {
            v.press(&ctx, k);
        }
        run(&mut v, 600.0, 1.0);
        // The window above goes down the document, and the one below to
        // the same place, where the pages are rendered at its zoom already.
        v.ed.view.center = v.ed.view.page_rect(6).center();
        let (asked, _) = run(&mut v, 600.0, 1.0);
        assert!(render(&asked, None) > 0);
        // Once there.
        assert!((0..100).any(|_| run(&mut v, 600.0, 1.0).1 != std::time::Duration::ZERO));
        v.press(&ctx, Key::Ctrl('w'));
        v.press(&ctx, Key::Char('j'));
        v.ed.view.center = v.ed.window_view(1).center;
        // On a screen made smaller, so that it lands there at once rather
        // than glides, and the window above needs no more pages.
        let (asked, sleep) = run(&mut v, 560.0, 1.0);
        assert!(asked.is_empty());
        let shown = |v: &Viewer, i: usize| v.panes[i].pages.iter().filter_map(|p| p.shown.as_ref()).count();
        assert_eq!(shown(&v, 0), shown(&v, 1));
        // Drawn again at once, as the pages it takes are seen only then.
        assert_eq!(sleep, std::time::Duration::ZERO);
        // Both ask for pages at a new resolution at once, but those
        // rendered for one are the other's too, which stops asking.
        let (asked, _) = run(&mut v, 560.0, 2.0);
        let current = v.panes[v.ed.current_window()].id;
        let n = render(&asked, Some(current));
        let (asked, _) = run(&mut v, 560.0, 2.0);
        let cancelled = asked.iter().filter(|r| matches!(r, Request::Cancel { window, .. } if *window != current));
        assert_eq!(cancelled.count(), n);
        for pane in &v.panes {
            let at = |s: f32| pane.pages.iter().filter(|p| p.shown.as_ref().is_some_and(|t| t.1 == s)).count();
            assert_eq!(at(v.ed.view.zoom * 2.0), n);
            assert!(pane.pages.iter().all(|p| p.requested.is_none()));
        }
    }

    #[test]
    fn every_window_split_off_in_a_frame_starts_with_the_pages() {
        use eframe::App;
        let mut v = viewer_on_a_glyph();
        let (tx, rx) = std::sync::mpsc::channel();
        v.worker.tx = tx;
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        v.worker.rx = Mutex::new(done_rx);
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        let mut run = |v: &mut Viewer| {
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0 + STATUS_HEIGHT)));
            let input = egui::RawInput { screen_rect, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| v.ui(ui, &mut frame));
            out.textures_delta.clear();
        };
        run(&mut v);
        let image = egui::ColorImage::filled([1, 1], Color32::WHITE);
        done_tx.send(Response::Rendered { window: 0, page: 0, scale: v.ed.view.zoom, image }).unwrap();
        run(&mut v);
        rx.try_iter().count();
        // As keys typed faster than frames are drawn.
        for k in [":vs", ":sp"].iter().flat_map(|c| c.chars().map(Key::Char).chain([Key::Enter])) {
            v.press(&ctx, k);
        }
        run(&mut v);
        assert_eq!(v.panes.len(), 3);
        assert!(v.panes.iter().all(|p| p.pages[0].shown.is_some()));
        assert!(!rx.try_iter().any(|r| matches!(r, Request::Render { .. })));
    }

    #[test]
    fn status_lines_stay_in_their_windows_however_small() {
        use eframe::App;
        let mut v = viewer_on_a_glyph();
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        let mut run = |v: &mut Viewer, w: f32, h: f32| {
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h + STATUS_HEIGHT)));
            let input = egui::RawInput { screen_rect, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| v.ui(ui, &mut frame));
            out.textures_delta.clear();
            out.shapes
        };
        run(&mut v, 800.0, 600.0);
        // Two windows on the left, one above the other, and one right of
        // them, then the screen made too small for their status lines.
        for k in [":vs", ":sp"].iter().flat_map(|c| c.chars().map(Key::Char).chain([Key::Enter])) {
            v.press(&ctx, k);
        }
        run(&mut v, 800.0, 600.0);
        let (w, h) = (100.0, 30.0);
        let shapes = run(&mut v, w, h);
        let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h));
        let whole = Rect { min: Vec2::ZERO, max: Vec2::new(w, h) };
        let to_egui = |r: Rect| egui::Rect::from_min_max(Pos2::new(r.min.x, r.min.y), Pos2::new(r.max.x, r.max.y));
        let frames: Vec<egui::Rect> = v.ed.window_rects(whole).into_iter().map(|(_, r)| to_egui(r)).collect();
        assert_eq!(frames.len(), 3);
        // Each line and its text in a window, where they are seen.
        for s in &shapes {
            let status = match &s.shape {
                EShape::Rect(r) => [STATUS_TEXT, STATUS_BACKGROUND].contains(&r.fill),
                EShape::Text(_) => true,
                _ => false,
            };
            let seen = s.shape.visual_bounding_rect().intersect(s.clip_rect).intersect(area);
            if status && seen.is_positive() {
                assert!(frames.iter().any(|f| f.expand(1e-3).contains_rect(seen)), "{seen:?} in {frames:?}");
            }
        }
    }

    /// A viewer as `viewer`, 800 by 600, its window on a canvas of `items`.
    fn viewer_on_canvas(items: Vec<Item>) -> Viewer {
        let mut v = viewer();
        let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page], Vec::new(), items, Vec2::new(800.0, 600.0));
        v.ed.key(Key::Char('g'));
        v.ed.key(Key::Char('c'));
        v.areas = vec![(v.ed.window_id(0), egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)))];
        v
    }

    /// What window 0 of `v` draws over 800 by 600 at `ppp` pixels a point,
    /// still or moving `moved` logical pixels down to where it is.
    fn canvas_drawn(v: &Viewer, ctx: &egui::Context, ppp: f32, moved: f32) -> Vec<egui::epaint::ClippedShape> {
        let mut input = egui::RawInput::default();
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut out = ctx.run_ui(input, |ui| {
            let view = v.ed.window_canvas_view(0);
            let drawn = Drawn::still(view.center);
            let trail = Drawn::still(view.center + Vec2::new(0.0, moved / view.zoom));
            v.draw_canvas(0, &ui.painter_at(area), area, ppp, drawn, trail, None);
        });
        out.textures_delta.clear();
        out.shapes
    }

    #[test]
    fn large_text_is_laid_out_at_a_size_egui_draws_and_scaled_up() {
        // egui leaves out glyphs over 1024 pixels.
        let text = |size| Item::Text { at: Vec2::ZERO, text: "W".into(), size, color: [0.0; 3] };
        let mut v = viewer_on_canvas(vec![text(crate::canvas::TEXT_SIZE), text(crate::canvas::TEXT_SIZE * crate::canvas::MAX_GROWTH)]);
        for k in ":zoom 800".chars().map(Key::Char).chain([Key::Enter]) {
            v.ed.key(k);
        }
        let ctx = egui::Context::default();
        let texts: Vec<(f32, f32, bool)> = (canvas_drawn(&v, &ctx, 2.0, 0.0).iter())
            .filter_map(|s| match &s.shape {
                EShape::Text(t) => {
                    let size = t.galley.job.sections[0].format.font_id.size;
                    let drawn = t.galley.rows.iter().any(|r| !r.row.visuals.mesh.is_empty());
                    Some((size, t.galley.rect.width(), drawn))
                }
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 2);
        for &(size, _, drawn) in &texts {
            assert!(drawn && size * 2.0 <= 1024.0, "{texts:?}");
        }
        // As large as it is.
        assert!((texts[1].1 / texts[0].1 / crate::canvas::MAX_GROWTH - 1.0).abs() < 1e-2, "{texts:?}");
    }

    #[test]
    fn clips_are_drawn_texel_for_pixel() {
        // 100.4 points across at a pixel a point: rendered 101 pixels
        // wide, the last only partly the area's, and drawn on 100.
        let rect = Rect { min: Vec2::new(10.0, 10.0), max: Vec2::new(110.4, 60.0) };
        let mut v = viewer_on_canvas(vec![Item::Clip { page: 0, rect, at: Vec2::ZERO, scale: 1.0 }]);
        for k in ":zoom 100".chars().map(Key::Char).chain([Key::Enter]) {
            v.ed.key(k);
        }
        let ctx = egui::Context::default();
        let tex = ctx.load_texture("clip", egui::ColorImage::filled([101, 50], Color32::WHITE), TextureOptions::LINEAR);
        v.panes[0].clips.insert(ClipKey::new(0, rect, 1.0), PageTexture { shown: Some((tex.clone(), 1.0)), requested: None });
        let shapes = canvas_drawn(&v, &ctx, 1.0, 0.0);
        let mesh = shapes.iter().find_map(|s| match &s.shape {
            EShape::Mesh(m) if m.texture_id == tex.id() => Some(m.clone()),
            _ => None,
        });
        let mesh = mesh.unwrap();
        let (u, x) = mesh.vertices.iter().fold((0.0f32, (f32::MAX, f32::MIN)), |(u, x), v| (u.max(v.uv.x), (x.0.min(v.pos.x), x.1.max(v.pos.x))));
        assert_eq!((u * 101.0, x.1 - x.0), (100.0, 100.0));
    }

    /// Runs the pointer of `v` over a frame of `events` on `ctx`.
    fn point(v: &mut Viewer, ctx: &egui::Context, events: Vec<Event>) {
        point_at(v, ctx, None, events);
    }

    /// As `point`, at `time`, and says whether the frame asks for another
    /// at once.
    fn point_at(v: &mut Viewer, ctx: &egui::Context, time: Option<f64>, events: Vec<Event>) -> bool {
        let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)));
        let input = egui::RawInput { screen_rect, events, time, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| v.pointer(ui.ctx()));
        out.textures_delta.clear();
        out.viewport_output[&egui::ViewportId::ROOT].repaint_delay == std::time::Duration::ZERO
    }

    #[test]
    fn pages_let_go_of_on_a_touchpad_go_on_until_stopped() {
        let fingers = |y: f32, phase| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, y),
            phase,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        let frame = |k: usize| Some(k as f64 / 60.0);
        // Scrolled down for four frames, then let go: where it is then.
        let thrown = |v: &mut Viewer, ctx: &egui::Context| {
            point_at(v, ctx, frame(0), vec![Event::PointerMoved(Pos2::new(400.0, 300.0))]);
            for k in 0..4 {
                point_at(v, ctx, frame(k), vec![fingers(-4.0, egui::TouchPhase::Move)]);
            }
            assert!(point_at(v, ctx, frame(3), vec![fingers(0.0, egui::TouchPhase::End)]));
            v.ed.view.center
        };
        // Whether it stays where it is from the frame after.
        let rests = |v: &mut Viewer, ctx: &egui::Context| {
            point_at(v, ctx, frame(5), Vec::new());
            let at = v.ed.view.center;
            point_at(v, ctx, frame(6), Vec::new());
            point_at(v, ctx, frame(7), Vec::new());
            v.ed.view.center == at && !v.fling.moving()
        };
        let (mut v, ctx) = (viewer_on_two_letters(), egui::Context::default());
        let let_go = thrown(&mut v, &ctx);
        // On down, less each frame, the viewer awake until it rests.
        let mut steps = vec![let_go.y];
        let mut k = 3;
        loop {
            k += 1;
            let awake = point_at(&mut v, &ctx, frame(k), Vec::new());
            steps.push(v.ed.view.center.y);
            if !awake {
                break;
            }
        }
        // But for the frame egui draws after the last asked for.
        let by: Vec<f32> = steps.windows(2).map(|s| s[1] - s[0]).filter(|&b| b != 0.0).collect();
        assert!(by.len() > 10 && by.windows(2).all(|b| b[0] < b[1] && b[1] < 0.0), "{by:?}");
        // What stops it: a button, a key, a pinch, the fingers again, the
        // wheel, and the overview of keys.
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        let press = button(400.0, 300.0, egui::PointerButton::Secondary, true);
        for stop in [Some(press), Some(Event::Zoom(1.0)), Some(fingers(1.0, egui::TouchPhase::Move)), Some(wheel), None] {
            let (mut v, ctx) = (viewer_on_two_letters(), egui::Context::default());
            thrown(&mut v, &ctx);
            match &stop {
                Some(ev) => drop(point_at(&mut v, &ctx, frame(4), vec![ev.clone()])),
                None => v.press(&ctx, Key::Char('l')),
            }
            assert!(rests(&mut v, &ctx), "{stop:?}");
        }
        let (mut v, ctx) = (viewer_on_two_letters(), egui::Context::default());
        thrown(&mut v, &ctx);
        keys_to(&mut v, ":help\n");
        assert!(rests(&mut v, &ctx));
        // At the end of the pages it goes no further.
        let (mut v, ctx) = (viewer_on_two_letters(), egui::Context::default());
        v.ed.view.scroll(Vec2::new(0.0, -1e6));
        thrown(&mut v, &ctx);
        assert!(rests(&mut v, &ctx));
    }

    #[test]
    fn the_pointer_dragged_over_the_pages_selects() {
        use crate::editor::Mode;
        use egui::PointerButton::Primary;
        let mut v = viewer_on_two_letters();
        let ctx = egui::Context::default();
        let (a, b) = (letter_on_screen(&v, 0, 0), letter_on_screen(&v, 0, 1));
        let moved = |p: Pos2| Event::PointerMoved(p);
        let press = |p: Pos2| button(p.x, p.y, Primary, true);
        let selected = |v: &Viewer| (v.ed.mode, v.ed.cursor.idx);
        // A click with a hand not quite still selects nothing.
        point(&mut v, &ctx, vec![moved(a), press(a), moved(a + egui::vec2(1.0, 1.0))]);
        assert_eq!(selected(&v), (Mode::Normal, 0));
        point(&mut v, &ctx, vec![moved(b)]);
        assert_eq!(selected(&v), (Mode::Visual { line: false }, 1));
        // Let go, it stays as the pointer goes on.
        point(&mut v, &ctx, vec![button(b.x, b.y, Primary, false), moved(a)]);
        assert_eq!(selected(&v), (Mode::Visual { line: false }, 1));
        // A key ends what the button held does.
        point(&mut v, &ctx, vec![press(a)]);
        v.press(&ctx, Key::Esc);
        point(&mut v, &ctx, vec![moved(b)]);
        assert_eq!(selected(&v), (Mode::Normal, 0));
    }

    fn button(x: f32, y: f32, button: egui::PointerButton, pressed: bool) -> Event {
        Event::PointerButton { pos: Pos2::new(x, y), button, pressed, modifiers: egui::Modifiers::NONE }
    }

    #[test]
    fn only_the_button_drawing_ends_the_line_as_it_is_let_go() {
        use egui::PointerButton::{Primary, Secondary};
        let mut v = viewer_on_canvas(Vec::new());
        let ctx = egui::Context::default();
        let moved = |x, y| Event::PointerMoved(Pos2::new(x, y));
        point(&mut v, &ctx, vec![moved(100.0, 100.0), button(100.0, 100.0, Primary, true)]);
        // Another button clicked as it draws.
        let other = vec![moved(150.0, 150.0), button(150.0, 150.0, Secondary, true), button(150.0, 150.0, Secondary, false)];
        point(&mut v, &ctx, other);
        point(&mut v, &ctx, vec![moved(200.0, 200.0)]);
        assert!(v.ed.canvas.is_empty());
        point(&mut v, &ctx, vec![button(200.0, 200.0, Primary, false)]);
        let end = v.canvas_point(0, Pos2::new(200.0, 200.0)).unwrap();
        let Some(Item::Ink { points, .. }) = v.ed.canvas.first() else { panic!("{:?}", v.ed.canvas) };
        assert!((points[points.len() - 1] - end).length() < 0.01, "{points:?}");
        // The window left, the line ends where the pointer last was.
        for left in [Event::WindowFocused(false), Event::PointerGone] {
            point(&mut v, &ctx, vec![button(300.0, 300.0, Primary, true), moved(350.0, 350.0), left]);
            assert!(v.held.is_none());
            point(&mut v, &ctx, vec![moved(400.0, 400.0)]);
        }
        assert_eq!(v.ed.canvas.len(), 3);
    }

    #[test]
    fn the_pointer_leaves_the_canvas_alone_under_the_overview_of_keys() {
        use egui::PointerButton::Middle;
        let mut v = viewer_on_canvas(Vec::new());
        let ctx = egui::Context::default();
        let moved = |x, y| Event::PointerMoved(Pos2::new(x, y));
        // Panning as it opens, and after.
        point(&mut v, &ctx, vec![moved(100.0, 100.0), button(100.0, 100.0, Middle, true)]);
        for k in ":help".chars().map(Key::Char).chain([Key::Enter]) {
            v.ed.key(k);
        }
        let view = |v: &Viewer| (v.ed.window_canvas_view(0).center, v.ed.window_canvas_view(0).zoom);
        let before = view(&v);
        let wheel = |modifiers| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -3.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers,
        };
        point(&mut v, &ctx, vec![moved(200.0, 200.0), button(200.0, 200.0, Middle, false)]);
        point(&mut v, &ctx, vec![button(200.0, 200.0, Middle, true), moved(300.0, 300.0), button(300.0, 300.0, Middle, false)]);
        point(&mut v, &ctx, vec![wheel(egui::Modifiers::NONE), wheel(egui::Modifiers::CTRL), Event::Zoom(2.0)]);
        point(&mut v, &ctx, vec![button(300.0, 300.0, egui::PointerButton::Primary, true), moved(350.0, 300.0)]);
        assert_eq!(view(&v), before);
        assert!(v.ed.canvas.is_empty() && v.held.is_none());
    }

    #[test]
    fn lines_drawn_by_hand_are_drawn_once_as_the_canvas_glides() {
        let line = Item::Ink { points: [Vec2::ZERO, Vec2::new(100.0, 100.0)].into(), width: 1.5, color: [0.0; 3] };
        let text = Item::Text { at: Vec2::ZERO, text: "W".into(), size: crate::canvas::TEXT_SIZE, color: [0.0; 3] };
        let v = viewer_on_canvas(vec![line, text]);
        let shapes = canvas_drawn(&v, &egui::Context::default(), 1.0, 40.0);
        let count = |f: fn(&EShape) -> bool| shapes.iter().filter(|s| f(&s.shape)).count();
        assert_eq!(count(|s| matches!(s, EShape::Path(p) if !p.closed)), 1);
        // What else is over the canvas blurs.
        assert_eq!(count(|s| matches!(s, EShape::Text(_))), MAX_OVERLAY_SAMPLES);
    }

    #[test]
    fn the_canvas_lands_at_once_where_the_pointer_pans_and_zooms_it() {
        let mut v = viewer_on_canvas(Vec::new());
        let ctx = egui::Context::default();
        let moved = |x, y| Event::PointerMoved(Pos2::new(x, y));
        // Where the canvas is drawn a frame after `events`.
        let drawn_after = |v: &mut Viewer, events: Vec<Event>| {
            v.panes[0].canvas_glide.step(v.ed.window_canvas_view(0), 0.016);
            point(v, &ctx, events);
            let view = v.ed.window_canvas_view(0).clone();
            (v.panes[0].canvas_glide.step(&view, 0.016), Drawn::still(view.center))
        };
        let pan = vec![moved(100.0, 100.0), button(100.0, 100.0, egui::PointerButton::Middle, true), moved(150.0, 130.0)];
        let (drawn, view) = drawn_after(&mut v, pan);
        assert_eq!(drawn, view);
        let (drawn, view) = drawn_after(&mut v, vec![Event::Zoom(1.5)]);
        assert_eq!(drawn, view);
        // The wheel scrolls smoothly.
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -3.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        let (drawn, view) = drawn_after(&mut v, vec![button(150.0, 130.0, egui::PointerButton::Middle, false), wheel]);
        assert_ne!(drawn, view);
    }

    #[test]
    fn fingers_zoom_with_ctrl_further_the_faster_they_go() {
        let fingers = |y: f32| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::CTRL,
        };
        for mut v in [viewer_on_canvas(Vec::new()), viewer_on_two_letters()] {
            let ctx = egui::Context::default();
            let zoom = |v: &Viewer| match v.ed.window_on_canvas(0) {
                true => v.ed.window_canvas_view(0).zoom,
                false => v.ed.window_view(0).zoom,
            };
            point_at(&mut v, &ctx, Some(0.0), vec![Event::PointerMoved(Pos2::new(400.0, 300.0))]);
            // How many times as far as the fingers went it zooms, once
            // they go `speed` logical pixels a second, now in, now out, at
            // 60 frames a second.
            let mut gain = |speed: f32, from: f64| {
                let mut gain = 0.0;
                for k in 0..12 {
                    let (before, y) = (zoom(&v), if k % 2 == 0 { speed / 60.0 } else { -speed / 60.0 });
                    point_at(&mut v, &ctx, Some(from + k as f64 / 60.0), vec![fingers(y)]);
                    gain = (zoom(&v) / before).ln() / (y / WHEEL_ZOOM);
                }
                gain
            };
            // As far as they go while slow, for a fine change, and by how
            // many times as fast from there on, up to the most.
            let (slow, fast, most) = (gain(ZOOM_GAIN.from / 2.0, 1.0), gain(ZOOM_GAIN.from * 3.0, 11.0), gain(ZOOM_GAIN.from * 12.0, 21.0));
            assert!((slow - 1.0).abs() < 1e-3 && (fast - 3.0).abs() < 0.05, "{slow} {fast}");
            assert!((most - ZOOM_GAIN.most).abs() < 1e-3, "{most}");
        }
    }

    #[test]
    fn fingers_that_come_down_again_zoom_with_ctrl_as_the_first_time() {
        let fingers = |y: f32, phase| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, y),
            phase,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::CTRL,
        };
        let mut v = viewer_on_two_letters();
        let ctx = egui::Context::default();
        point_at(&mut v, &ctx, Some(0.0), vec![Event::PointerMoved(Pos2::new(400.0, 300.0))]);
        // By how much they zoom as they come down at `at`, and lift.
        let mut zoomed = |at: f64| {
            let before = v.ed.view.zoom;
            point_at(&mut v, &ctx, Some(at), vec![fingers(10.0, egui::TouchPhase::Start)]);
            point_at(&mut v, &ctx, Some(at + 1.0 / 60.0), vec![fingers(0.0, egui::TouchPhase::End)]);
            v.ed.view.zoom / before
        };
        let (first, again) = (zoomed(1.0), zoomed(3.0));
        assert!((first - again).abs() < 1e-5, "{first} {again}");
    }

    #[test]
    fn the_wheel_scrolls_across_with_shift() {
        let mut v = viewer_on_two_letters();
        // Half as wide, so that the pages have somewhere to go across.
        v.areas = vec![(v.ed.window_id(0), egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 600.0)))];
        v.ed.resize_window(0, Vec2::new(400.0, 600.0));
        let ctx = egui::Context::default();
        let wheel = |unit, modifiers| Event::MouseWheel {
            unit,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers,
        };
        let (line, fingers) = (egui::MouseWheelUnit::Line, egui::MouseWheelUnit::Point);
        let shift = egui::Modifiers::SHIFT;
        point(&mut v, &ctx, vec![Event::PointerMoved(Pos2::new(200.0, 300.0))]);
        // A line down goes as far to the right instead.
        let before = v.ed.view.center;
        point(&mut v, &ctx, vec![wheel(line, shift)]);
        assert_eq!(v.ed.view.center, before + Vec2::new(WHEEL_LINE, 0.0));
        // As one that comes as turned across already.
        let across = Event::MouseWheel {
            unit: line,
            delta: egui::vec2(-1.0, 0.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: shift,
        };
        point(&mut v, &ctx, vec![across]);
        let center = v.ed.view.center;
        assert!(center.x > before.x + WHEEL_LINE && center.y == before.y, "{center:?}");
        // Fingers go down as they do without, and with Ctrl the wheel
        // zooms as it does without.
        let before = v.ed.view.center;
        point(&mut v, &ctx, vec![wheel(fingers, shift)]);
        assert_eq!(v.ed.view.center, before - Vec2::new(0.0, 1.0));
        let zoom = v.ed.view.zoom;
        point(&mut v, &ctx, vec![wheel(line, shift | egui::Modifiers::CTRL)]);
        assert!((v.ed.view.zoom / zoom - (-WHEEL_LINE / WHEEL_ZOOM).exp()).abs() < 1e-5);
    }

    #[test]
    fn the_wheel_scrolls_further_the_faster_it_turns() {
        let wheel = |ctrl| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: if ctrl { egui::Modifiers::CTRL } else { egui::Modifiers::NONE },
        };
        let mut v = viewer_on_two_letters();
        let ctx = egui::Context::default();
        point_at(&mut v, &ctx, Some(0.0), vec![Event::PointerMoved(Pos2::new(400.0, 300.0))]);
        // How far each line scrolls, the wheel turned `lines` a second,
        // from where the pages have as far to go.
        let top = v.ed.view.center;
        let mut lines = |v: &mut Viewer, lines: f64, from: f64| -> Vec<f32> {
            let mut went = Vec::new();
            for k in 0..10 {
                v.ed.view.center = top;
                point_at(v, &ctx, Some(from + k as f64 / lines), vec![wheel(false)]);
                went.push(top.y - v.ed.view.center.y);
            }
            went
        };
        // A line as it is turned by hand, the first of them too, and
        // by how many times as fast as that from there on, once it is
        // told how fast.
        let (slow, fast) = (lines(&mut v, 5.0, 1.0), lines(&mut v, 30.0, 11.0));
        assert!(slow.iter().all(|l| (l - WHEEL_LINE).abs() < 1e-3), "{slow:?}");
        assert!((fast[0] - WHEEL_LINE).abs() < 1e-3 && fast.windows(2).all(|l| l[0] < l[1]), "{fast:?}");
        assert!((fast[9] / WHEEL_LINE - 30.0 / WHEEL_GAIN.from).abs() < 0.1, "{fast:?}");
        v.ed.view.center = top;
        // With Ctrl it zooms by as much however fast.
        let mut zoomed = Vec::new();
        for k in 0..6 {
            let before = v.ed.view.zoom;
            point_at(&mut v, &ctx, Some(21.0 + k as f64 / 30.0), vec![wheel(true)]);
            zoomed.push(v.ed.view.zoom / before);
        }
        assert!(zoomed.iter().all(|z| (z - zoomed[0]).abs() < 1e-5 && *z < 1.0), "{zoomed:?}");
    }

    #[test]
    fn clips_show_what_is_rendered_of_them_until_rendered_at_their_size() {
        let rect = Rect { min: Vec2::new(10.0, 10.0), max: Vec2::new(110.0, 60.0) };
        let mut v = viewer_on_canvas(vec![Item::Clip { page: 0, rect, at: Vec2::ZERO, scale: 1.0 }]);
        let (tx, rx) = std::sync::mpsc::channel();
        v.worker.tx = tx;
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        v.worker.rx = Mutex::new(done_rx);
        let ctx = egui::Context::default();
        let asked = |rx: &std::sync::mpsc::Receiver<Request>| {
            let asked = rx.try_iter().filter_map(|r| if let Request::RenderClip { clip, scale, .. } = r { Some((clip, scale)) } else { None });
            asked.collect::<Vec<_>>()
        };
        let render = |v: &mut Viewer, (clip, scale): (ClipKey, f32)| {
            let image = egui::ColorImage::filled([2, 2], Color32::WHITE);
            done_tx.send(Response::RenderedClip { window: 0, clip, scale, image }).unwrap();
            v.poll_worker(&ctx);
        };
        // The textures each time the clip is drawn.
        let drawn = |v: &Viewer| {
            let shapes = canvas_drawn(v, &ctx, 1.0, 0.0);
            let textures = shapes.iter().filter_map(|s| if let EShape::Mesh(m) = &s.shape { Some(m.texture_id) } else { None });
            textures.filter(|&t| t != egui::TextureId::default()).collect::<Vec<_>>()
        };
        v.request_renders(1.0);
        let first = asked(&rx)[0];
        render(&mut v, first);
        let tex = drawn(&v);
        assert_eq!(tex.len(), 1);
        // Made larger, it shows the render at the old size, stretched,
        // until rendered at its size, rather than nothing.
        keys_to(&mut v, "m+");
        v.request_renders(1.0);
        let larger = asked(&rx)[0];
        assert_eq!(drawn(&v), tex);
        render(&mut v, larger);
        v.request_renders(1.0);
        assert_eq!(drawn(&v).len(), 1);
        assert_ne!(drawn(&v), tex);
        assert_eq!(v.panes[0].clips.len(), 1);
        // Zoomed twice, the render for the first zoom shows until the
        // second's comes.
        keys_to(&mut v, "\n+");
        v.request_renders(1.0);
        let zoomed = asked(&rx)[0];
        keys_to(&mut v, "+");
        v.request_renders(1.0);
        let again = asked(&rx)[0];
        render(&mut v, zoomed);
        let t = &v.panes[0].clips[&larger.0];
        assert_eq!((t.shown.as_ref().map(|s| s.1), t.requested), (Some(zoomed.1), Some(again.1)));
    }

    #[test]
    fn a_window_split_off_starts_with_the_clips_of_the_canvas() {
        let rect = Rect { min: Vec2::new(10.0, 10.0), max: Vec2::new(110.0, 60.0) };
        let mut v = viewer_on_canvas(vec![Item::Clip { page: 0, rect, at: Vec2::ZERO, scale: 1.0 }]);
        let (tx, rx) = std::sync::mpsc::channel();
        v.worker.tx = tx;
        let ctx = egui::Context::default();
        v.request_renders(1.0);
        let Some(Request::RenderClip { clip, scale, .. }) = rx.try_iter().next() else { panic!() };
        let tex = ctx.load_texture("clip", egui::ColorImage::filled([2, 2], Color32::WHITE), TextureOptions::LINEAR);
        v.panes[0].clips.insert(clip, PageTexture { shown: Some((tex, scale)), requested: None });
        keys_to(&mut v, ":vs\n");
        v.sync_panes();
        v.request_renders(1.0);
        assert_eq!(v.panes.len(), 2);
        assert!(v.panes.iter().all(|p| p.clips.get(&clip).is_some_and(|t| t.shown.is_some())));
        assert!(rx.try_iter().next().is_none());
    }

    #[test]
    fn clips_nearest_the_middle_of_the_screen_are_rendered_first() {
        let view = viewer_on_canvas(Vec::new()).ed.window_canvas_view(0).clone();
        let middle = view.canvas_at(view.center);
        let clip = |page: usize, dx: f32| {
            let rect = Rect { min: Vec2::ZERO, max: Vec2::new(10.0, 10.0) };
            Item::Clip { page, rect, at: middle + Vec2::new(dx, 0.0) / view.zoom, scale: 1.0 }
        };
        let mut v = viewer_on_canvas(vec![clip(0, -350.0), clip(1, 200.0), clip(2, 0.0), clip(3, -100.0)]);
        let (tx, rx) = std::sync::mpsc::channel();
        v.worker.tx = tx;
        v.request_renders(1.0);
        let pages: Vec<usize> = rx.try_iter().filter_map(|r| if let Request::RenderClip { clip, .. } = r { Some(clip.page) } else { None }).collect();
        assert_eq!(pages, [2, 3, 1, 0]);
    }

    #[test]
    fn clips_no_longer_wanted_are_not_rendered() {
        let rect = Rect { min: Vec2::new(10.0, 10.0), max: Vec2::new(110.0, 60.0) };
        let mut v = viewer_on_canvas(vec![Item::Clip { page: 0, rect, at: Vec2::ZERO, scale: 1.0 }]);
        let (tx, rx) = std::sync::mpsc::channel();
        v.worker.tx = tx;
        let cancelled = |rx: &std::sync::mpsc::Receiver<Request>| {
            rx.try_iter().filter_map(|r| if let Request::CancelClip { window, clip } = r { Some((window, clip)) } else { None }).collect::<Vec<_>>()
        };
        // Deleted before it is rendered.
        v.request_renders(1.0);
        let Some(Request::RenderClip { clip, .. }) = rx.try_iter().next() else { panic!() };
        keys_to(&mut v, "x");
        v.request_renders(1.0);
        assert_eq!(cancelled(&rx), [(0, clip)]);
        // Shown in a window closed before it is rendered.
        keys_to(&mut v, "u:vs\n");
        v.sync_panes();
        v.request_renders(1.0);
        rx.try_iter().count();
        for (i, pane) in v.panes.iter_mut().enumerate() {
            pane.clips.get_mut(&clip).unwrap().requested = Some(i as f32 + 2.0);
        }
        let closed = v.ed.window_id(v.ed.current_window());
        keys_to(&mut v, ":q\n");
        v.sync_panes();
        assert_eq!(cancelled(&rx), [(closed, clip)]);
    }

    #[test]
    fn a_press_after_a_key_that_closes_its_window_goes_to_no_other() {
        let mut v = viewer_on_canvas(Vec::new());
        keys_to(&mut v, ":vs\n");
        let (closed, other) = (v.ed.current_window(), 1 - v.ed.current_window());
        let half = |x| egui::Rect::from_min_size(Pos2::new(x, 0.0), egui::vec2(400.0, 600.0));
        v.areas = vec![(v.ed.window_id(closed), half(0.0)), (v.ed.window_id(other), half(400.0))];
        // As drawn last frame, the key comes before the press in this one.
        keys_to(&mut v, ":q\n");
        let ctx = egui::Context::default();
        let primary = egui::PointerButton::Primary;
        point(&mut v, &ctx, vec![button(100.0, 100.0, primary, true), Event::PointerMoved(Pos2::new(150.0, 100.0))]);
        point(&mut v, &ctx, vec![button(150.0, 100.0, primary, false)]);
        assert!(v.ed.canvas.is_empty());
    }

    /// A viewer as `viewer`, 800 by 600, on a page with the letters a and
    /// b on lines far apart, the cursor on a.
    pub(super) fn viewer_on_two_letters() -> Viewer {
        use crate::text::{Glyph, PageText, Quad};
        let mut v = viewer();
        let page = crate::pdf::PageInfo { size: Vec2::new(600.0, 800.0), origin: Vec2::ZERO };
        v.ed.open(vec![page], Vec::new(), Vec::new(), Vec2::new(800.0, 600.0));
        let glyph = |c, x: f32, y: f32| {
            let p = |x, y| Vec2::new(x, y);
            Glyph { c, quad: Quad { ul: p(x, y), ur: p(x + 6.0, y), ll: p(x, y + 10.0), lr: p(x + 6.0, y + 10.0) } }
        };
        let mut text = PageText::default();
        text.push_line(0, [glyph('a', 50.0, 100.0)]);
        text.push_line(1, [glyph('b', 300.0, 300.0)]);
        v.ed.set_text(0, text);
        v.areas = vec![(v.ed.window_id(0), egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)))];
        v
    }

    /// Where the middle of letter `idx` of the first page is on the
    /// screen, in window `i` of `v`.
    pub(super) fn letter_on_screen(v: &Viewer, i: usize, idx: usize) -> Pos2 {
        let (area, view) = (v.area(i).unwrap(), v.ed.window_view(i));
        let quad = v.ed.text.glyph(crate::text::Pos { page: 0, idx }).unwrap().quad;
        let at = screen(area, Drawn::still(view.center))(view.to_world(0, quad.center()));
        assert!(area.contains(at), "{at:?} in {area:?}");
        at
    }

    #[test]
    fn a_click_on_the_pages_takes_the_window_and_puts_the_cursor_there() {
        use egui::PointerButton::{Primary, Secondary};
        let mut v = viewer_on_two_letters();
        keys_to(&mut v, ":vs\n");
        let (current, other) = (v.ed.current_window(), 1 - v.ed.current_window());
        let half = |x| egui::Rect::from_min_size(Pos2::new(x, 0.0), egui::vec2(400.0, 600.0));
        v.areas = vec![(v.ed.window_id(current), half(0.0)), (v.ed.window_id(other), half(400.0))];
        for i in 0..2 {
            v.ed.resize_window(i, Vec2::new(400.0, 600.0));
        }
        let ctx = egui::Context::default();
        let b = letter_on_screen(&v, other, 1);
        // Only the primary button.
        point(&mut v, &ctx, vec![button(b.x, b.y, Secondary, true), button(b.x, b.y, Secondary, false)]);
        assert_eq!((v.ed.current_window(), v.ed.cursor.idx), (current, 0));
        point(&mut v, &ctx, vec![button(b.x, b.y, Primary, true)]);
        assert_eq!((v.ed.current_window(), v.ed.cursor.idx), (other, 1));
        // As it is pressed, with nothing to go on with as it moves.
        assert!(v.held.is_none());
        // Not under the overview of keys.
        keys_to(&mut v, ":help\n");
        let a = letter_on_screen(&v, other, 0);
        point(&mut v, &ctx, vec![button(a.x, a.y, Primary, true)]);
        assert_eq!(v.ed.cursor.idx, 1);
    }

    #[test]
    fn a_click_shows_the_cursor_again_as_a_key_does() {
        let mut v = viewer_on_two_letters();
        let corners = v.cursor_corners();
        let hidden = (0..1000).map(|i| i as f64 / 100.0).find(|&t| v.blink.step(corners, t).0 == 0.0).unwrap();
        // On the letter the cursor is on already, which moving it to would
        // show it again anyway.
        let a = letter_on_screen(&v, 0, 0);
        let events = vec![button(a.x, a.y, egui::PointerButton::Primary, true)];
        let input = egui::RawInput { time: Some(hidden), events, ..Default::default() };
        let mut out = egui::Context::default().run_ui(input, |ui| v.pointer(ui.ctx()));
        out.textures_delta.clear();
        assert_eq!(v.cursor_corners(), corners);
        assert_eq!(v.blink.step(corners, hidden).0, 1.0);
    }

    #[test]
    fn the_wheel_scrolls_the_pages_of_the_window_it_is_over() {
        let mut v = viewer_on_two_letters();
        keys_to(&mut v, ":vs\n");
        let (current, other) = (v.ed.current_window(), 1 - v.ed.current_window());
        let half = |x| egui::Rect::from_min_size(Pos2::new(x, 0.0), egui::vec2(400.0, 600.0));
        v.areas = vec![(v.ed.window_id(current), half(0.0)), (v.ed.window_id(other), half(400.0))];
        for i in 0..2 {
            v.ed.resize_window(i, Vec2::new(400.0, 600.0));
        }
        let ctx = egui::Context::default();
        let wheel = |unit, x, y| Event::MouseWheel {
            unit,
            delta: egui::vec2(x, y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        let centers = |v: &Viewer| [current, other].map(|i| v.ed.window_view(i).center);
        let [here, there] = centers(&v);
        // A line of the wheel down: the pages go up, in the window not
        // current, which it stays.
        point(&mut v, &ctx, vec![Event::PointerMoved(Pos2::new(600.0, 300.0)), wheel(egui::MouseWheelUnit::Line, 0.0, -1.0)]);
        assert_eq!(centers(&v), [here, there - Vec2::new(0.0, WHEEL_LINE)]);
        assert_eq!(v.ed.current_window(), current);
        // Two fingers on a touchpad, by as far as they go while slow,
        // also sideways, where the pointer was last seen.
        v.panes[other].glide.step(v.ed.window_view(other), 0.016);
        point(&mut v, &ctx, vec![wheel(egui::MouseWheelUnit::Point, -1.0, 0.75)]);
        assert_eq!(centers(&v), [here, there + Vec2::new(1.0, 0.75 - WHEEL_LINE)]);
        // And further as they go faster: 8 times as fast, over 4 times.
        point(&mut v, &ctx, vec![wheel(egui::MouseWheelUnit::Point, -8.0, -6.0)]);
        let went = centers(&v)[1] - there - Vec2::new(1.0, 0.75 - WHEEL_LINE);
        assert!(went.x > 8.0 * 4.0 && (went.y / went.x + 0.75).abs() < 1e-3, "{went:?}");
        // There at once, under the fingers.
        let view = v.ed.window_view(other);
        assert_eq!(v.panes[other].glide.step(view, 0.016), Drawn::still(view.center));
        // The wheel smoothly, as keys scroll them.
        point(&mut v, &ctx, vec![wheel(egui::MouseWheelUnit::Line, 0.0, -3.0)]);
        let view = v.ed.window_view(other);
        assert_ne!(v.panes[other].glide.step(view, 0.016), Drawn::still(view.center));
        // Not under the overview of keys.
        keys_to(&mut v, ":help\n");
        let before = centers(&v);
        point(&mut v, &ctx, vec![wheel(egui::MouseWheelUnit::Line, 0.0, -3.0)]);
        assert_eq!(centers(&v), before);
    }

    #[test]
    fn the_pages_land_at_once_where_the_pointer_zooms_them() {
        let mut v = viewer_on_two_letters();
        let ctx = egui::Context::default();
        let b = letter_on_screen(&v, 0, 1);
        // Where the pages are drawn a frame after `events`.
        let drawn_after = |v: &mut Viewer, events: Vec<Event>| {
            v.panes[0].glide.step(v.ed.window_view(0), 0.016);
            point(v, &ctx, events);
            let view = v.ed.window_view(0).clone();
            (v.panes[0].glide.step(&view, 0.016), Drawn::still(view.center))
        };
        let zoom = v.ed.view.zoom;
        // A line of the wheel with Ctrl, by about what + zooms by, the
        // letter under the pointer staying there.
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::CTRL,
        };
        let (drawn, view) = drawn_after(&mut v, vec![Event::PointerMoved(b), wheel]);
        assert_eq!(drawn, view);
        // Blurred back to the zoom they were at.
        assert!(v.panes[0].glide.trail(drawn).scale < 1.0);
        assert!((v.ed.view.zoom / zoom - (WHEEL_LINE / WHEEL_ZOOM).exp()).abs() < 1e-5);
        assert!((letter_on_screen(&v, 0, 1) - b).length() < 1e-2);
        // And a pinch, by more than the fingers part.
        let (drawn, view) = drawn_after(&mut v, vec![Event::Zoom(1.5)]);
        assert_eq!(drawn, view);
        assert!((v.ed.view.zoom / zoom - (WHEEL_LINE / WHEEL_ZOOM).exp() * 1.5f32.powf(PINCH_ZOOM)).abs() < 1e-5);
        assert!((letter_on_screen(&v, 0, 1) - b).length() < 1e-2);
        // Not under the overview of keys.
        keys_to(&mut v, ":help\n");
        let zoom = v.ed.view.zoom;
        point(&mut v, &ctx, vec![Event::Zoom(1.5)]);
        assert_eq!(v.ed.view.zoom, zoom);
    }

    /// Presses `keys` in `v`, each a letter or Enter.
    fn keys_to(v: &mut Viewer, keys: &str) {
        for c in keys.chars() {
            v.ed.key(if c == '\n' { Key::Enter } else { Key::Char(c) });
        }
    }

    #[test]
    fn page_images_snap_to_pixels() {
        let rect = egui::Rect::from_min_size(Pos2::new(25.32, 10.7), egui::vec2(100.4, 200.3));
        let at = page_image_rect(rect, [201, 401], 2.0, 2.0, 2.0);
        assert_eq!(at, egui::Rect::from_min_size(Pos2::new(25.5, 10.5), egui::vec2(100.5, 200.5)));
        // A texture from before a zoom is stretched over the page.
        assert_eq!(page_image_rect(rect, [201, 401], 2.0, 2.2, 2.0), rect);
    }
}

/// Scripted runs for end-to-end checks. Once the document is loaded, the
/// keys in `VIDF_KEYS` are pressed (Vim notation such as `<Esc>`, `<CR>`,
/// `<C-d>`), then the window is captured to `VIDF_SHOT` and the app exits.
#[cfg(feature = "e2e")]
mod e2e {
    use std::sync::atomic::{AtomicBool, Ordering};

    use eframe::egui::ColorImage;

    use super::*;

    /// A key, or what the pointer does at points on the screen, in
    /// logical pixels: pressed with a tool and dragged through them on
    /// the canvas, clicked on the pages, or scrolling them by as far.
    enum Step {
        Key(Key),
        Drag(Tool, Vec<Pos2>),
        Click(Pos2),
        Scroll(Pos2, egui::Vec2),
    }

    impl Step {
        /// Whether it is of the pointer, which finds the windows where
        /// they were drawn last.
        fn pointer(&self) -> bool {
            !matches!(self, Step::Key(_))
        }
    }

    pub struct Script {
        keys: Vec<Step>,
        shot: PathBuf,
        frames: u32,
        stage: u8,
        done: Arc<AtomicBool>,
    }

    /// Keys in Vim's notation, and drags as `<Draw 10,20 30,40>`, or
    /// `Erase` or `Move` for the eraser or the hand; a drag through no
    /// point, or through what is not one, is refused rather than typed.
    /// Also `<Click 10,20>` on the pages, and `<Scroll 10,20 0,-300>` to
    /// drag them 300 up as the wheel does over the first point.
    fn parse(s: &str) -> Result<Vec<Step>, String> {
        let mut out = Vec::new();
        let mut rest = s;
        while let Some(c) = rest.chars().next() {
            if c == '<' {
                if let Some(end) = rest.find('>') {
                    let mut words = rest[1..end].split(' ');
                    let tool = match words.next() {
                        Some("Draw") => Some(Tool::Pen),
                        Some("Erase") => Some(Tool::Eraser),
                        Some("Move") => Some(Tool::Hand),
                        _ => None,
                    };
                    let point = |w: &str| w.split_once(',').and_then(|(x, y)| Some(Pos2::new(x.parse().ok()?, y.parse().ok()?)));
                    if let Some(name @ ("Click" | "Scroll")) = rest[1..end].split(' ').next() {
                        let points = words.map(point).collect::<Option<Vec<_>>>();
                        out.push(match (name, points.as_deref()) {
                            ("Click", Some(&[at])) => Step::Click(at),
                            ("Scroll", Some(&[at, by])) => Step::Scroll(at, by.to_vec2()),
                            _ => return Err(format!("not a {}: {}", name.to_lowercase(), &rest[..=end])),
                        });
                        rest = &rest[end + 1..];
                        continue;
                    }
                    if let Some(tool) = tool {
                        let points = words.map(point).collect::<Option<Vec<_>>>().filter(|p| !p.is_empty());
                        let Some(points) = points else { return Err(format!("not a drag: {}", &rest[..=end])) };
                        out.push(Step::Drag(tool, points));
                        rest = &rest[end + 1..];
                        continue;
                    }
                    let k = match &rest[1..end] {
                        "Esc" => Some(Key::Esc),
                        "CR" => Some(Key::Enter),
                        "BS" => Some(Key::Backspace),
                        "Space" => Some(Key::Char(' ')),
                        n if n.starts_with("C-") && n.len() == 3 => n.chars().nth(2).map(Key::Ctrl),
                        _ => None,
                    };
                    if let Some(k) = k {
                        out.push(Step::Key(k));
                        rest = &rest[end + 1..];
                        continue;
                    }
                }
            }
            out.push(Step::Key(Key::Char(c)));
            rest = &rest[c.len_utf8()..];
        }
        Ok(out)
    }

    impl Script {
        /// The script in the environment, if any, or why it cannot run.
        pub fn from_env() -> Result<Option<Script>, String> {
            let (Ok(keys), Ok(shot)) = (std::env::var("VIDF_KEYS"), std::env::var("VIDF_SHOT")) else { return Ok(None) };
            let keys = parse(&keys).map_err(|e| format!("VIDF_KEYS: {e}"))?;
            Ok(Some(Script { keys, shot: shot.into(), frames: 0, stage: 0, done: Arc::default() }))
        }
    }

    /// Writes an RGBA screenshot as PNG, using MuPDF's encoder.
    fn save_png(image: &ColorImage, path: &std::path::Path) -> Result<(), String> {
        let [w, h] = image.size;
        let mut pix = mupdf::Pixmap::new_with_w_h(&mupdf::Colorspace::device_rgb(), w as i32, h as i32, false)
            .map_err(|e| e.to_string())?;
        let stride = pix.stride() as usize;
        let samples = pix.samples_mut();
        for (y, row) in image.pixels.chunks(w).enumerate() {
            for (x, p) in row.iter().enumerate() {
                samples[y * stride + x * 3..][..3].copy_from_slice(&[p.r(), p.g(), p.b()]);
            }
        }
        pix.save_as(path.to_str().ok_or("non UTF-8 path")?, mupdf::pixmap::ImageFormat::PNG).map_err(|e| e.to_string())
    }

    pub fn step(v: &mut Viewer, ctx: &egui::Context) {
        let cursor = v.cursor_corners();
        let Some(script) = &mut v.script else { return };
        ctx.request_repaint();
        // Never blinks, so that a shot shows the cursor however long the
        // keys take to settle.
        v.blink.reset(ctx.input(|i| i.time));
        let loaded = v.opened && v.ed.text.pages.iter().all(Option::is_some);
        let settled = loaded
            && v.panes.iter().all(|p| p.pages.iter().chain(p.clips.values()).all(|p| p.requested.is_none()))
            && v.panes.iter().enumerate().all(|(i, p)| {
                let cursor = cursor.filter(|_| i == v.ed.current_window());
                if v.ed.window_on_canvas(i) {
                    let view = v.ed.window_canvas_view(i);
                    return !p.canvas_glide.moving(view) && !p.canvas_cursor.moving(cursor);
                }
                let view = v.ed.window_view(i);
                !p.glide.moving(view) && !p.page_glide.moving(view) && !p.cursor.moving(cursor)
            })
            && !v.shake.moving();
        script.frames += 1;
        let pointer = script.keys.first().is_some_and(Step::pointer);
        // A step of the pointer finds the windows where they were drawn
        // last, and the text there, so none before both are.
        let found = !pointer || loaded && !v.areas.is_empty();
        match script.stage {
            // Keys up to a step of the pointer, and from it in a frame
            // after, as it finds the windows where they were drawn last.
            0 if found && (settled || pointer && script.frames > 1) => {
                script.frames = 0;
                let drag = script.keys.iter().skip(1).position(Step::pointer);
                let steps: Vec<Step> = script.keys.drain(..drag.map_or(script.keys.len(), |d| d + 1)).collect();
                if script.keys.is_empty() {
                    script.stage = 1;
                }
                for step in steps {
                    match step {
                        Step::Key(k) => v.press(ctx, k),
                        Step::Drag(tool, points) => {
                            let Some(i) = v.window_at(points[0]) else { continue };
                            if v.canvas_point(i, points[0]).is_some_and(|at| v.ed.press(i, tool, at)) {
                                for &p in &points[1..] {
                                    v.ed.drag(v.canvas_point(i, p).unwrap());
                                }
                                v.ed.release();
                            }
                        }
                        Step::Click(at) => {
                            let Some(i) = v.window_at(at) else { continue };
                            if let Some(at) = v.pages_point(i, at) {
                                v.ed.click(i, at);
                            }
                        }
                        Step::Scroll(at, by) => {
                            let Some(i) = v.window_at(at) else { continue };
                            match v.ed.window_on_canvas(i) {
                                true => v.ed.pan_canvas(i, Vec2::new(by.x, by.y)),
                                false => v.ed.pan_pages(i, Vec2::new(by.x, by.y)),
                            }
                        }
                    }
                }
            }
            1 if settled && script.frames > 5 => {
                let (shot, done) = (script.shot.clone(), script.done.clone());
                let callback = egui::ScreenshotCallback::new(move |image| {
                    if let Err(e) = save_png(&image, &shot) {
                        eprintln!("screenshot: {e}");
                    }
                    done.store(true, Ordering::SeqCst);
                });
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
                script.stage = 2;
            }
            2 if script.done.load(Ordering::SeqCst) => v.quit(ctx),
            _ => {}
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn drags_through_no_point_or_what_is_not_one_are_refused() {
            for drag in ["<Draw>", "<Erase 10,20 x>", "<Move 1,2 3>", "<Click>", "<Click 1,2 3,4>", "<Scroll 1,2>", "<Scroll 1,2 x>"] {
                assert!(parse(drag).is_err(), "{drag}");
            }
            let steps = parse("i<Esc><Move 1,2>").unwrap();
            assert!(matches!(&steps[..], [Step::Key(Key::Char('i')), Step::Key(Key::Esc), Step::Drag(Tool::Hand, p)] if p.len() == 1));
            let steps = parse("<Click 1,2><Scroll 3,4 0,-5>").unwrap();
            assert!(matches!(&steps[..], [Step::Click(p), Step::Scroll(q, by)] if (p.x, q.y, by.y) == (1.0, 4.0, -5.0)));
            // Nothing a drag or a key names is typed.
            assert_eq!(parse("<x>").unwrap().len(), 3);
        }

        #[test]
        fn a_step_of_the_pointer_first_waits_for_the_windows_to_be_drawn() {
            let mut v = super::super::tests::viewer_on_two_letters();
            let b = super::super::tests::letter_on_screen(&v, 0, 1);
            let keys = parse(&format!("<Click {},{}>", b.x, b.y)).unwrap();
            v.script = Some(Script { keys, shot: PathBuf::new(), frames: 0, stage: 0, done: Arc::default() });
            // Frames before the document opens, and its windows are drawn.
            let areas = std::mem::take(&mut v.areas);
            v.opened = false;
            let ctx = egui::Context::default();
            for _ in 0..3 {
                step(&mut v, &ctx);
            }
            (v.opened, v.areas) = (true, areas);
            step(&mut v, &ctx);
            assert_eq!(v.ed.cursor.idx, 1);
        }
    }
}
