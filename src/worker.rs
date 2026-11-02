//! A thread owning the MuPDF document, so rendering and text extraction never
//! block the UI.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui::{Color32, ColorImage};

use crate::annot::Annot;
use crate::canvas::Item;
use crate::geom::Rect;
use crate::pdf::{self, PageInfo};
use crate::text::PageText;

/// What a clip on the canvas is rendered for: an area of a page, in its
/// points, shown at a scale of the canvas. Clips alike share a render.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClipKey {
    pub page: usize,
    rect: [u32; 4],
    scale: u32,
}

impl ClipKey {
    pub fn new(page: usize, rect: Rect, scale: f32) -> ClipKey {
        let rect = [rect.min.x, rect.min.y, rect.max.x, rect.max.y].map(f32::to_bits);
        ClipKey { page, rect, scale: scale.to_bits() }
    }

    pub fn rect(&self) -> Rect {
        let [x0, y0, x1, y1] = self.rect.map(f32::from_bits);
        Rect { min: crate::geom::Vec2::new(x0, y0), max: crate::geom::Vec2::new(x1, y1) }
    }

    /// The area it is of, whatever the scale.
    pub fn area(&self) -> (usize, [u32; 4]) {
        (self.page, self.rect)
    }
}

/// Renders are asked for by window, each rendering pages at its own zoom.
pub enum Request {
    Render { window: u64, page: usize, scale: f32 },
    /// Stops rendering `page` for `window` if a request for it is still queued.
    Cancel { window: u64, page: usize },
    /// A clip on the canvas, for `window`, at `scale` pixels a point.
    RenderClip { window: u64, clip: ClipKey, scale: f32 },
    /// Stops rendering `clip` for `window` if a request for it is still queued.
    CancelClip { window: u64, clip: ClipKey },
    Save { annots: Vec<Annot>, canvas: Vec<Item> },
}

pub enum Response {
    /// The document, and whether its original part holds a canvas of an
    /// older ViDF update, which nothing on the canvas is written over.
    Opened { pages: Vec<PageInfo>, annots: Vec<Annot>, canvas: Vec<Item>, older_canvas: bool, warning: Option<String> },
    Text { page: usize, text: PageText },
    /// Built here rather than on the UI thread, which only uploads it.
    Rendered { window: u64, page: usize, scale: f32, image: ColorImage },
    RenderedClip { window: u64, clip: ClipKey, scale: f32, image: ColorImage },
    /// The annotations and the canvas written.
    Saved(Result<(Vec<Annot>, Vec<Item>), String>),
    Failed(String),
}

/// The canvas the file holds: whether it can be read, the one the
/// original part of the file holds, if it can be read, and whether ViDF's
/// update holds it.
struct Stored {
    canvas: Result<(), String>,
    base: Option<Vec<Item>>,
    own: bool,
}

impl Stored {
    /// What to write of `canvas` with the annotations: none where the
    /// original part of the file holds it as it is. A canvas that cannot
    /// be read is not written over: where ViDF's own update holds it,
    /// nothing is written, as a write replaces that update; elsewhere the
    /// annotations are, unless something is put on the canvas in its place.
    fn to_write<'a>(&self, canvas: &'a [Item]) -> Result<Option<&'a [Item]>, String> {
        match &self.canvas {
            Err(e) if self.own => Err(format!("the canvas cannot be read ({e}), so ViDF writes nothing over it")),
            Err(e) if !canvas.is_empty() => Err(format!("the canvas cannot be read ({e}): delete what is put on it to write")),
            Err(_) => Ok(None),
            Ok(()) => Ok((self.base.as_deref() != Some(canvas)).then_some(canvas)),
        }
    }
}

/// Wakes the UI event loop after a response is sent.
pub type Waker = Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>;

pub struct Worker {
    pub tx: Sender<Request>,
    pub rx: Mutex<Receiver<Response>>,
}

pub fn spawn(path: PathBuf, waker: Waker) -> Worker {
    let (req_tx, req_rx) = mpsc::channel();
    let (resp_tx, resp_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("mupdf".into())
        .spawn(move || {
            let send = |r: Response| {
                let ok = resp_tx.send(r).is_ok();
                if let Some(wake) = waker.get() {
                    wake();
                }
                ok
            };
            run(path, req_rx, send);
        })
        .expect("failed to spawn the MuPDF thread");
    Worker { tx: req_tx, rx: Mutex::new(resp_rx) }
}

fn run(path: PathBuf, rx: Receiver<Request>, send: impl Fn(Response) -> bool) {
    let opened = match pdf::open(&path) {
        Ok(o) => o,
        Err(e) => {
            send(Response::Failed(e));
            return;
        }
    };
    let doc = opened.doc;
    let base_len = opened.base_len;
    let mut stamp = opened.stamp;
    let mut texts: VecDeque<usize> = (0..opened.pages.len()).collect();
    let stored = Stored { canvas: opened.canvas.as_ref().map(|_| ()).map_err(Clone::clone), base: opened.base_canvas.ok(), own: opened.own_canvas };
    // One that cannot be read shows as none.
    let (canvas, older_canvas) = (opened.canvas.unwrap_or_default(), stored.to_write(&[]).is_ok_and(|w| w.is_some()));
    if !send(Response::Opened { pages: opened.pages, annots: opened.annots, canvas, older_canvas, warning: opened.warning }) {
        return;
    }
    let mut renders: VecDeque<(u64, usize, f32)> = VecDeque::new();
    let mut clips: VecDeque<(u64, ClipKey, f32)> = VecDeque::new();
    loop {
        // Block only when there is nothing left to do in the background.
        let mut incoming = Vec::new();
        if renders.is_empty() && clips.is_empty() && texts.is_empty() {
            match rx.recv() {
                Ok(r) => incoming.push(r),
                Err(_) => return,
            }
        }
        incoming.extend(rx.try_iter());
        for req in incoming {
            match req {
                // Only the latest scale for a page in a window matters.
                Request::Render { window, page, scale } => {
                    renders.retain(|r| (r.0, r.1) != (window, page));
                    renders.push_back((window, page, scale));
                }
                Request::Cancel { window, page } => renders.retain(|r| (r.0, r.1) != (window, page)),
                // As for pages, only the latest scale matters.
                Request::RenderClip { window, clip, scale } => {
                    clips.retain(|c| (c.0, c.1) != (window, clip));
                    clips.push_back((window, clip, scale));
                }
                Request::CancelClip { window, clip } => clips.retain(|c| (c.0, c.1) != (window, clip)),
                Request::Save { annots, canvas } => {
                    let result = stored
                        .to_write(&canvas)
                        .and_then(|write| pdf::save(&path, base_len, &annots, write, &mut stamp))
                        .map(|()| (annots, canvas));
                    if !send(Response::Saved(result)) {
                        return;
                    }
                }
            }
        }
        let resp = if let Some((window, page, scale)) = renders.pop_front() {
            match pdf::render(&doc, page, scale, |[r, g, b]| Color32::from_rgb(r, g, b)) {
                Ok((w, h, pixels)) => {
                    let image = ColorImage::new([w as usize, h as usize], pixels);
                    Response::Rendered { window, page, scale, image }
                }
                Err(e) => Response::Failed(format!("page {}: {e}", page + 1)),
            }
        } else if let Some((window, clip, scale)) = clips.pop_front() {
            match pdf::render_area(&doc, clip.page, clip.rect(), scale, |[r, g, b]| Color32::from_rgb(r, g, b)) {
                Ok((w, h, pixels)) => {
                    let image = ColorImage::new([w as usize, h as usize], pixels);
                    Response::RenderedClip { window, clip, scale, image }
                }
                Err(e) => Response::Failed(format!("clip of page {}: {e}", clip.page + 1)),
            }
        } else if let Some(page) = texts.pop_front() {
            // A page whose text cannot be read is still viewable.
            Response::Text { page, text: pdf::extract_text(&doc, page).unwrap_or_default() }
        } else {
            continue;
        };
        if !send(resp) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Vec2;

    #[test]
    fn annotations_are_written_beside_an_older_canvas_that_cannot_be_read() {
        let item = Item::Text { at: Vec2::ZERO, text: "x".into(), size: 12.0, color: [0.0; 3] };
        // As the original part of the file has it, the canvas is left so.
        let older = Stored { canvas: Err("line 2 not understood".into()), base: None, own: false };
        assert_eq!(older.to_write(&[]), Ok(None));
        assert!(older.to_write(std::slice::from_ref(&item)).is_err());
        // ViDF's own update holds it, which writing replaces.
        let own = Stored { own: true, ..older };
        assert!(own.to_write(&[]).is_err());
        // A canvas read is written unless the original part has it.
        let read = Stored { canvas: Ok(()), base: Some(vec![item.clone()]), own: false };
        assert_eq!(read.to_write(std::slice::from_ref(&item)), Ok(None));
        // An empty one is written over an older one.
        assert_eq!(read.to_write(&[]), Ok(Some(&[][..])));
        let none = Stored { canvas: Ok(()), base: Some(Vec::new()), own: false };
        assert_eq!(none.to_write(&[]), Ok(None));
    }
}
