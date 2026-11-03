//! Everything that touches MuPDF: opening, rendering, text extraction, and
//! storing annotations.
//!
//! Annotations are never merged into the original bytes. They are appended
//! as one incremental update, and each of them records the length and the
//! hash of the file before that update (`/ViDFBase`, `/ViDFHash`). Writing
//! again replaces everything after that length in place, so the file is
//! always "original bytes + at most one ViDF update", and clearing all
//! annotations restores the original byte for byte.
//!
//! The canvas goes in the same update, as private data of ViDF's in the
//! document's catalog, which other viewers ignore (`/PieceInfo`, ISO
//! 32000-1, 14.5): a stream of text that records the base as the
//! annotations do.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::geom::Vec2;
use mupdf::color::AnnotationColor;
use mupdf::pdf::{Intent, PdfAnnotationType, PdfDocument, PdfObject, PdfWriteOptions};
use mupdf::{Buffer, Colorspace, Matrix, TextPageFlags};

use crate::annot::{cjk, leader_end, note_rect, wrap, Annot, AnnotKind};
use crate::canvas::{self, Item};
use crate::cjk_coverage;
use crate::text::{Glyph, PageText, Quad};

const BASE_KEY: &str = "ViDFBase";
const HASH_KEY: &str = "ViDFHash";
const NAME_PREFIX: &str = "vidf-";
const AUTHOR: &str = "ViDF";
/// ViDF's key in the catalog's `/PieceInfo`, whose `/Private` stream
/// holds the canvas.
const PIECE_KEY: &str = "ViDF";
const NOTE_FONT: &str = "Helv";
const NOTE_FILL: [f32; 3] = [1.0, 1.0, 0.97];
const DAMAGED: &str = "this PDF is damaged and cannot be annotated without rewriting it";

#[derive(Clone, Copy, Debug)]
pub struct PageInfo {
    pub size: Vec2,
    /// Top-left corner of the page bounds in page coordinates.
    pub origin: Vec2,
}

pub struct Opened {
    /// The document without ViDF annotations, used for rendering and text.
    pub doc: PdfDocument,
    /// Length of the file without ViDF annotations.
    pub base_len: usize,
    pub pages: Vec<PageInfo>,
    pub annots: Vec<Annot>,
    /// Older ViDF annotations that became part of the original.
    pub stale: usize,
    /// The canvas, or why it cannot be read.
    pub canvas: Result<Vec<Item>, String>,
    /// The canvas in the original part of the file, which an update need
    /// not hold again.
    pub base_canvas: Result<Vec<Item>, String>,
    /// Whether the original part holds a canvas, as an older ViDF update
    /// leaves one there once another program changes the file after it.
    pub stale_canvas: bool,
    /// Whether the ViDF update holds a canvas.
    pub own_canvas: bool,
    pub warning: Option<String>,
    pub stamp: Stamp,
}

/// What the file held when ViDF last read or wrote it, so that changes
/// made by other programs are never written over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    len: usize,
    hash: u64,
}

impl Stamp {
    fn of(bytes: &[u8]) -> Stamp {
        Stamp { len: bytes.len(), hash: hash(bytes) }
    }
}

/// FNV-1a over 64-bit words: fast, and stable across builds, since it is
/// stored in files.
fn hash(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    let (words, rest) = bytes.as_chunks::<8>();
    for w in words.iter().map(|&w| u64::from_le_bytes(w)).chain(rest.iter().map(|&b| u64::from(b))) {
        h = (h ^ w).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// What a ViDF annotation records about the original part of the file:
/// its length and, since that part need not end in `%%EOF`, its hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Base {
    len: i32,
    hash: Option<u64>,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn vec2(p: mupdf::Point) -> Vec2 {
    Vec2::new(p.x, p.y)
}

fn point(v: Vec2) -> mupdf::Point {
    mupdf::Point::new(v.x, v.y)
}

fn from_mupdf_quad(q: mupdf::Quad) -> Quad {
    Quad { ul: vec2(q.ul), ur: vec2(q.ur), ll: vec2(q.ll), lr: vec2(q.lr) }
}

fn to_mupdf_quad(q: &Quad) -> mupdf::Quad {
    mupdf::Quad::new(point(q.ul), point(q.ur), point(q.ll), point(q.lr))
}

fn rgb(c: [f32; 3]) -> AnnotationColor {
    AnnotationColor::Rgb { red: c[0], green: c[1], blue: c[2] }
}

fn from_annot_color(c: Option<AnnotationColor>) -> [f32; 3] {
    match c {
        Some(AnnotationColor::Rgb { red, green, blue }) => [red, green, blue],
        Some(AnnotationColor::Gray(g)) => [g; 3],
        _ => [0.0; 3],
    }
}

/// Whether `bytes` ends like a complete PDF revision.
fn ends_with_eof(bytes: &[u8]) -> bool {
    let end = bytes.iter().rposition(|b| !b" \t\r\n\0".contains(b)).map_or(0, |i| i + 1);
    bytes[..end].ends_with(b"%%EOF")
}

/// Whether the latest revision of `doc` directly follows its first `len`
/// bytes, so that no other program appended an update after it.
fn is_last_update(doc: &PdfDocument, len: usize) -> bool {
    let prev = doc.trailer().ok().and_then(|t| t.get_dict("Prev").ok().flatten());
    let prev = prev.and_then(|p| usize::try_from(p.as_int().ok()?).ok());
    prev.is_some_and(|p| p < len)
}

fn is_ours(annot: &mupdf::pdf::PdfAnnotation) -> bool {
    let name = annot.object().get_dict("NM").ok().flatten().and_then(|n| n.as_string().ok());
    name.is_some_and(|n| n.starts_with(NAME_PREFIX))
}

/// ViDF annotations, each with the base it records.
fn load_annots(doc: &PdfDocument) -> Result<Vec<(Option<Base>, Annot)>, String> {
    let mut out = Vec::new();
    for page in 0..doc.page_count().map_err(err)? {
        let p = doc.load_pdf_page(page).map_err(err)?;
        for a in p.annotations() {
            if !is_ours(&a) {
                continue;
            }
            let obj = a.object();
            let len = obj.get_dict(BASE_KEY).map_err(err)?.map(|v| v.as_int()).transpose().map_err(err)?;
            let digest = obj.get_dict(HASH_KEY).ok().flatten();
            let hash = digest.and_then(|v| u64::from_str_radix(&v.as_string().ok()?, 16).ok());
            let base = len.map(|len| Base { len, hash });
            let page = page as usize;
            match a.r#type().map_err(err)? {
                PdfAnnotationType::Highlight => {
                    let quads = a.quad_points().map_err(err)?.into_iter().map(from_mupdf_quad).collect();
                    let color = from_annot_color(a.color().map_err(err)?);
                    out.push((base, Annot { page, color, kind: AnnotKind::Highlight { quads } }));
                }
                PdfAnnotationType::FreeText => {
                    let r = a.rect().map_err(err)?;
                    let text = a.contents().map_err(err)?.unwrap_or_default().to_owned();
                    let da = a.default_appearance().map_err(err)?;
                    let size = da.as_ref().map_or(crate::annot::NOTE_SIZE, |d| d.size);
                    let color = from_annot_color(da.and_then(|d| d.color));
                    let (at, width) = (Vec2::new(r.x0, r.y0), r.x1 - r.x0);
                    let anchor = callout_start(&obj, &p.ctm().map_err(err)?)?;
                    out.push((base, Annot { page, color, kind: AnnotKind::Note { at, width, text, size, anchor } }));
                }
                _ => {}
            }
        }
    }
    Ok(out)
}

/// The stream that holds the canvas in the catalog of `doc`, if any.
fn canvas_stream(doc: &PdfDocument) -> Result<Option<PdfObject>, String> {
    let Some(pieces) = doc.catalog().map_err(err)?.get_dict("PieceInfo").map_err(err)? else { return Ok(None) };
    let Some(ours) = pieces.get_dict(PIECE_KEY).map_err(err)? else { return Ok(None) };
    Ok(ours.get_dict("Private").map_err(err)?.filter(|p| p.is_stream().unwrap_or(false)))
}

/// The base that the canvas `stream` records: none without its hash,
/// which ViDF recorded before it wrote a canvas, so that a canvas is
/// never taken for ViDF's own by the length of the base alone.
fn canvas_base(stream: &PdfObject) -> Option<Base> {
    let len = stream.get_dict(BASE_KEY).ok()??.as_int().ok()?;
    let hash = u64::from_str_radix(&stream.get_dict(HASH_KEY).ok()??.as_string().ok()?, 16).ok()?;
    Some(Base { len, hash: Some(hash) })
}

/// What is put on the canvas of `doc`: nothing if it has none.
fn read_canvas(doc: &PdfDocument) -> Result<Vec<Item>, String> {
    let Some(stream) = canvas_stream(doc)? else { return Ok(Vec::new()) };
    let bytes = stream.read_stream().map_err(err)?;
    let items = canvas::decode(&String::from_utf8(bytes).map_err(|_| "the canvas is not text".to_string())?)?;
    clips_on_pages(doc, &items)?;
    Ok(items)
}

/// Fails if a clip of `items` is of a page that `doc` does not have.
fn clips_on_pages(doc: &PdfDocument, items: &[Item]) -> Result<(), String> {
    let pages = doc.page_count().map_err(err)? as usize;
    let missing = items.iter().find_map(|it| match it {
        Item::Clip { page, .. } if *page >= pages => Some(page + 1),
        _ => None,
    });
    missing.map_or(Ok(()), |page| Err(format!("a clip of page {page}, which the PDF does not have")))
}

/// Finds the ViDF update of the file `bytes`: the length of the file
/// before it, the annotations in it, and whether it holds the canvas.
/// ViDF annotations elsewhere are stale and only counted: another program
/// changed the file after they were written, so they are part of the
/// original now.
fn own_update(full: &PdfDocument, bytes: &[u8]) -> Result<(usize, Vec<Annot>, usize, bool), String> {
    let found = load_annots(full)?;
    let canvas = canvas_stream(full)?.map(|s| canvas_base(&s));
    let latest = found.iter().filter_map(|f| f.0).chain(canvas.flatten()).max();
    let intact = |base: Base| {
        let len = usize::try_from(base.len).ok().filter(|&len| len > 0 && len < bytes.len())?;
        // Updates saved before the hash was recorded only had the length.
        let same = base.hash.map_or_else(|| ends_with_eof(&bytes[..len]), |h| h == hash(&bytes[..len]));
        (same && is_last_update(full, len)).then_some(len)
    };
    let Some(base_len) = latest.and_then(intact) else { return Ok((bytes.len(), Vec::new(), found.len(), false)) };
    let (own, stale): (Vec<_>, Vec<_>) = found.into_iter().partition(|f| f.0 == latest);
    Ok((base_len, own.into_iter().map(|f| f.1).collect(), stale.len(), canvas == Some(latest)))
}

pub fn open(path: &Path) -> Result<Opened, String> {
    static FONTS: std::sync::Once = std::sync::Once::new();
    // Before any document asks for a font; ViDF's notes ask for theirs
    // once another program has made them part of the original.
    FONTS.call_once(|| mupdf::set_font_loader(crate::fonts::ForPdf::default()));
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let full = PdfDocument::from_bytes(&bytes).map_err(err)?;
    if full.needs_password().map_err(err)? {
        return Err("encrypted PDFs are not supported".into());
    }
    let (base_len, annots, stale, own_canvas) = own_update(&full, &bytes)?;
    let canvas = read_canvas(&full);
    let mut warnings = Vec::new();
    if stale > 0 {
        warnings.push(stale_warning(stale));
    }
    if let Err(e) = &canvas {
        // Writing replaces ViDF's own update, which would lose it.
        let saved = if own_canvas { "nothing can be written" } else { "annotations can be written, but not the canvas" };
        warnings.push(format!("the canvas cannot be read ({e}), so {saved}"));
    }
    if !can_annotate(&bytes[..base_len]) {
        warnings.push("this PDF is damaged, so ViDF cannot save annotations to it".to_string());
    }
    let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
    let doc = if base_len == bytes.len() {
        full
    } else {
        drop(full);
        PdfDocument::from_bytes(&bytes[..base_len]).map_err(err)?
    };
    let base_canvas = if own_canvas { read_canvas(&doc) } else { canvas.clone() };
    let stale_canvas = canvas_stream(&doc)?.is_some();
    let mut pages = Vec::new();
    for i in 0..doc.page_count().map_err(err)? {
        let b = doc.load_page(i).map_err(err)?.bounds().map_err(err)?;
        pages.push(PageInfo { size: Vec2::new(b.x1 - b.x0, b.y1 - b.y0), origin: Vec2::new(b.x0, b.y0) });
    }
    let stamp = Stamp::of(&bytes);
    Ok(Opened { doc, base_len, pages, annots, stale, canvas, base_canvas, stale_canvas, own_canvas, warning, stamp })
}

fn stale_warning(n: usize) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} older ViDF annotation{s} can no longer be changed: another program modified the file")
}

/// Whether annotations can be saved after `base`. MuPDF repairs a damaged
/// file when it first loads a broken object, which may be long after
/// opening it, and cannot save it incrementally after that; so load every
/// object now, as saving would. That takes about 4 ms for 3600 objects.
fn can_annotate(base: &[u8]) -> bool {
    let Ok(doc) = PdfDocument::from_bytes(base) else { return false };
    for num in 1..doc.xref_len().unwrap_or(0) {
        let _ = doc.xref_object(num as i32);
    }
    doc.can_be_saved_incrementally()
}

/// Renders `page` at `scale` pixels per point, converting each RGB pixel
/// with `pixel`, row by row from the top.
pub fn render<P>(
    doc: &PdfDocument,
    page: usize,
    scale: f32,
    pixel: impl Fn([u8; 3]) -> P,
) -> Result<(u32, u32, Vec<P>), String> {
    let p = doc.load_page(page as i32).map_err(err)?;
    let pix = p
        .to_pixmap(&Matrix::new_scale(scale, scale), &Colorspace::device_rgb(), false, true)
        .map_err(err)?;
    let (w, h, n) = (pix.width() as usize, pix.height() as usize, pix.n() as usize);
    let stride = pix.stride() as usize;
    let mut out = Vec::with_capacity(w * h);
    for row in pix.samples().chunks(stride).take(h) {
        out.extend(row[..w * n].chunks_exact(n).map(|px| pixel([px[0], px[1], px[2]])));
    }
    Ok((w as u32, h as u32, out))
}

/// Renders the area `rect` of `page`, in its points, at `scale` pixels a
/// point, as `render` renders all of it: from its top-left corner, as many
/// whole pixels as cover it.
pub fn render_area<P>(
    doc: &PdfDocument,
    page: usize,
    rect: crate::geom::Rect,
    scale: f32,
    pixel: impl Fn([u8; 3]) -> P,
) -> Result<(u32, u32, Vec<P>), String> {
    let p = doc.load_page(page as i32).map_err(err)?;
    let size = (rect.size() * scale).ceil().max(Vec2::ONE);
    let mut pix = mupdf::Pixmap::new(&Colorspace::device_rgb(), 0, 0, size.x as i32, size.y as i32, false).map_err(err)?;
    pix.clear_with(255).map_err(err)?;
    let mut ctm = Matrix::new_scale(scale, scale);
    ctm.pre_translate(-rect.min.x, -rect.min.y);
    p.run(&mupdf::Device::from_pixmap(&pix).map_err(err)?, &ctm).map_err(err)?;
    let (w, h, n) = (pix.width() as usize, pix.height() as usize, pix.n() as usize);
    let stride = pix.stride() as usize;
    let mut out = Vec::with_capacity(w * h);
    for row in pix.samples().chunks(stride).take(h) {
        out.extend(row[..w * n].chunks_exact(n).map(|px| pixel([px[0], px[1], px[2]])));
    }
    Ok((w as u32, h as u32, out))
}

pub fn extract_text(doc: &PdfDocument, page: usize) -> Result<PageText, String> {
    let p = doc.load_page(page as i32).map_err(err)?;
    let tp = p.to_text_page(TextPageFlags::empty()).map_err(err)?;
    let mut text = PageText::default();
    for (bi, block) in tp.blocks().enumerate() {
        if block.r#type() != mupdf::text_page::TextBlockType::Text {
            continue;
        }
        for line in block.lines() {
            let glyphs = line.chars().filter_map(|c| Some(Glyph { c: c.char()?, quad: from_mupdf_quad(c.quad()) }));
            text.push_line(bi as u32, glyphs);
        }
    }
    Ok(text)
}

/// Where the callout line of a FreeText starts, in page coordinates: the
/// point that it is about.
fn callout_start(annot: &PdfObject, ctm: &Matrix) -> Result<Option<Vec2>, String> {
    let intent = annot.get_dict("IT").map_err(err)?.map(|it| it.as_name()).transpose().map_err(err)?;
    let Some(cl) = annot.get_dict("CL").map_err(err)?.filter(|_| intent.as_deref() == Some(b"FreeTextCallout")) else {
        return Ok(None);
    };
    let coord = |i| cl.get_array(i).ok().flatten().and_then(|v| v.as_float().ok());
    let (Some(x), Some(y)) = (coord(0), coord(1)) else { return Ok(None) };
    let (x, y) = ctm.transform_xy(x, y);
    Ok(Some(Vec2::new(x, y)))
}

/// Draws a line from `anchor` to the edge of the note in `rect`, both in
/// page coordinates, as the callout line of the FreeText `an`.
fn set_callout(an: &mut mupdf::pdf::PdfAnnotation, page: &mupdf::pdf::PdfPage, doc: &PdfDocument, rect: crate::geom::Rect, anchor: Vec2) -> Result<(), String> {
    let to_pdf = page.ctm().map_err(err)?.invert().ok_or("the page cannot be drawn")?;
    let mut cl = doc.new_array().map_err(err)?;
    for p in [anchor, leader_end(rect, anchor)] {
        let (x, y) = to_pdf.transform_xy(p.x, p.y);
        cl.array_push(PdfObject::new_real(x).map_err(err)?).map_err(err)?;
        cl.array_push(PdfObject::new_real(y).map_err(err)?).map_err(err)?;
    }
    an.set_intent(Intent::FreetextCallout).map_err(err)?;
    an.object().dict_put("CL", cl).map_err(err)
}

/// The appearance stream of a note, and the box of its text: its
/// bounding box without the callout line around it.
fn note_appearance(annot: &PdfObject) -> Result<(PdfObject, [f32; 4]), String> {
    let missing = || "note has no appearance stream".to_string();
    let ap = annot.get_dict("AP").map_err(err)?.ok_or_else(missing)?;
    let ap = ap.get_dict("N").map_err(err)?.ok_or_else(missing)?;
    let bbox = ap.get_dict("BBox").map_err(err)?.ok_or_else(missing)?;
    let mut b = [0.0; 4];
    for (i, v) in b.iter_mut().enumerate() {
        *v = bbox.get_array(i as i32).map_err(err)?.ok_or_else(missing)?.as_float().map_err(err)?;
    }
    if let Some(rd) = annot.get_dict("RD").map_err(err)? {
        for (i, v) in b.iter_mut().enumerate() {
            let d = rd.get_array(i as i32).map_err(err)?.ok_or_else(missing)?.as_float().map_err(err)?;
            *v += if i < 2 { d } else { -d };
        }
    }
    Ok((ap, b))
}

/// Paints an opaque box, which MuPDF would not as it ignores /IC for
/// FreeText; it keeps the note readable over body text in any viewer.
fn note_fill([x0, y0, x1, y1]: [f32; 4]) -> String {
    let [r, g, b] = NOTE_FILL;
    format!("q {r} {g} {b} rg {x0} {y0} {} {} re f Q\n", x1 - x0, y1 - y0)
}

/// Paints the box under the text MuPDF drew.
fn fill_note_background(annot: &PdfObject) -> Result<(), String> {
    let (mut ap, bbox) = note_appearance(annot)?;
    // The stream holds text in the font's encoding, which is not UTF-8.
    let mut content = note_fill(bbox).into_bytes();
    content.extend(ap.read_stream().map_err(err)?);
    ap.write_stream_buffer(&Buffer::from_bytes(&content).map_err(err)?).map_err(err)
}

/// An Adobe collection of the letters of Chinese, Japanese or Korean,
/// which viewers draw from a font of their own, as ViDF embeds none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Collection {
    Japan1,
    Gb1,
    Cns1,
    Korea1,
}

impl Collection {
    /// The collection with the most of the letters of `text` that
    /// Helvetica lacks, but Hangul, which Korea1 has: all of them, mostly.
    /// Preferred is Japanese for a note with kana, and otherwise the
    /// language of `locale`, or Japanese, as each draws Han its own way.
    fn of(text: &str, locale: &str) -> Collection {
        let kana = |c: char| matches!(c as u32, 0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F);
        let locale = locale.to_ascii_lowercase();
        let preferred = if text.chars().any(kana) {
            Collection::Japan1
        } else if locale.starts_with("ko") {
            Collection::Korea1
        } else if !locale.starts_with("zh") {
            Collection::Japan1
        } else if ["tw", "hk", "mo", "hant"].iter().any(|r| locale[2..].contains(r)) {
            Collection::Cns1
        } else {
            Collection::Gb1
        };
        let letters: Vec<char> = text.chars().filter(|&c| win_ansi(c).is_none() && c != '\n' && !hangul(c)).collect();
        let all = [preferred, Collection::Japan1, Collection::Gb1, Collection::Cns1, Collection::Korea1];
        // The first of those with the most.
        all.into_iter().rev().max_by_key(|c| letters.iter().filter(|&&l| c.has(l)).count()).unwrap()
    }

    fn has(self, c: char) -> bool {
        let ranges = match self {
            Collection::Japan1 => cjk_coverage::JAPAN1,
            Collection::Gb1 => cjk_coverage::GB1,
            Collection::Cns1 => cjk_coverage::CNS1,
            Collection::Korea1 => cjk_coverage::KOREA1,
        };
        let c = c as u32;
        ranges.binary_search_by(|&(lo, hi)| if hi < c { std::cmp::Ordering::Less } else if lo > c { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal }).is_ok()
    }

    /// The locale of letters, as the C library would read it.
    fn locale() -> String {
        ["LC_ALL", "LC_CTYPE", "LANG"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.is_empty()).unwrap_or_default()
    }

    /// The name of the collection, as Adobe gives it.
    fn ordering(self) -> &'static str {
        match self {
            Collection::Japan1 => "Japan1",
            Collection::Gb1 => "GB1",
            Collection::Cns1 => "CNS1",
            Collection::Korea1 => "Korea1",
        }
    }

    /// Adds the font to `doc`: a CIDFont of the collection set in Unicode,
    /// its descriptor an object of its own, as PDF requires.
    fn font(self, doc: &mut PdfDocument) -> Result<PdfObject, String> {
        let ordering = self.ordering();
        let (name, supplement, encoding) = match self {
            Collection::Japan1 => ("HeiseiKakuGo-W5", 6, "UniJIS-UTF16-H"),
            Collection::Gb1 => ("AdobeHeitiStd-Regular", 5, "UniGB-UTF16-H"),
            Collection::Cns1 => ("MHei-Medium", 7, "UniCNS-UTF16-H"),
            Collection::Korea1 => ("HYGoThic-Medium", 2, "UniKS-UTF16-H"),
        };
        let descriptor = format!(
            "<< /Type /FontDescriptor /FontName /{name} /Flags 4 /ItalicAngle 0 \
             /FontBBox [ -100 -140 1100 880 ] /Ascent 880 /Descent -120 /CapHeight 700 /StemV 80 >>"
        );
        let descriptor = doc.add_object(&doc.new_object_from_str(&descriptor).map_err(err)?).map_err(err)?;
        let font = format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /{encoding} /DescendantFonts [ \
             << /Type /Font /Subtype /CIDFontType0 /BaseFont /{name} /DW 1000 \
             /CIDSystemInfo << /Registry (Adobe) /Ordering ({ordering}) /Supplement {supplement} >> \
             /FontDescriptor {} 0 R >> ] >>",
            descriptor.as_indirect().map_err(err)?
        );
        doc.add_object(&doc.new_object_from_str(&font).map_err(err)?).map_err(err)
    }
}

/// Whether `c` is Hangul, which only Korea1 has, and fonts for it may
/// lack the kana and Han letters it has as well.
fn hangul(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xFFA0..=0xFFDC)
}

/// `c` in WinAnsiEncoding, that of Helvetica in notes.
fn win_ansi(c: char) -> Option<u8> {
    const HIGH: [char; 32] = [
        '€', '\0', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\0', 'Ž', '\0', //
        '\0', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\0', 'ž', 'Ÿ',
    ];
    match c as u32 {
        0x20..=0x7E | 0xA0..=0xFF => Some(c as u8),
        _ => HIGH.iter().position(|&h| h == c && h != '\0').map(|i| 0x80 + i as u8),
    }
}

/// Draws the `text` of a note, its lines wrapped, as MuPDF would, but
/// its letters that Helvetica lacks from fonts of Adobe collections,
/// which MuPDF cannot draw as ViDF is built without such fonts: Hangul
/// from Korea1, the rest from the one `Collection::of` picks for
/// `locale`.
fn draw_note(
    doc: &mut PdfDocument,
    fonts: &mut Vec<(Option<Collection>, PdfObject)>,
    annot: &PdfObject,
    text: &str,
    size: f32,
    [r, g, b]: [f32; 3],
    locale: &str,
) -> Result<(), String> {
    let main = Collection::of(text, locale);
    // The font of each letter: Helvetica, or that of a collection. A
    // letter that its collection lacks, such as the jamo of old Hangul,
    // gets a dot, as MuPDF draws.
    let font_of = |c: char| match c {
        _ if win_ansi(c).is_some() => None,
        _ if hangul(c) => Some(Collection::Korea1).filter(|k| k.has(c)),
        _ => Some(main).filter(|m| m.has(c)),
    };
    let name = |key: Option<Collection>| key.map_or("Helv", Collection::ordering);
    let (mut ap, bbox) = note_appearance(annot)?;
    // On a page turned a quarter, MuPDF turns the text upright with it,
    // and sets it from what is the box's width on the page.
    let rotate = annot.get_dict("Rotate").map_err(err)?.map(|r| r.as_int()).transpose().map_err(err)?;
    let h = if matches!(rotate, Some(90 | 270)) { bbox[2] - bbox[0] } else { bbox[3] - bbox[1] };
    // What MuPDF drew before its text: the callout line, and the clip to
    // the box, from whose corner the text is set.
    let drawn = ap.read_stream().map_err(err)?;
    let bt = drawn.windows(3).position(|w| w == b"BT\n").ok_or("note has no text drawn")?;
    let mut s = note_fill(bbox);
    s += std::str::from_utf8(&drawn[..bt]).map_err(err)?;
    s += &format!("BT\n{r} {g} {b} rg\n");
    // As MuPDF: the first baseline 0.8 of the size below the top, and the
    // rest 1.2 of it apart.
    s += &format!("0 {} Td\n", h + 0.4 * size);
    let mut used = Vec::new();
    for line in text.lines() {
        s += &format!("0 {} Td\n", -1.2 * size);
        let mut chars = line.chars().peekable();
        while let Some(&c) = chars.peek() {
            let key = font_of(c);
            let mut hex = String::new();
            while let Some(c) = chars.next_if(|&c| font_of(c) == key) {
                match (key, win_ansi(c)) {
                    (None, byte) => hex += &format!("{:02x}", byte.unwrap_or(0xB7)),
                    (Some(_), _) => c.encode_utf16(&mut [0; 2]).iter().for_each(|u| hex += &format!("{u:04x}")),
                }
            }
            s += &format!("/{} {size} Tf <{hex}> Tj\n", name(key));
            if !used.contains(&key) {
                used.push(key);
            }
        }
    }
    s += "ET\nQ\n";
    ap.write_stream_string(&s).map_err(err)?;
    let mut font_dict = doc.new_dict().map_err(err)?;
    for key in used {
        // Each font is written once, for all the notes that use it.
        let font = match fonts.iter().find(|(k, _)| *k == key) {
            Some((_, f)) => f.try_clone().map_err(err)?,
            None => {
                let helvetica = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
                let f = match key {
                    None => doc.add_object(&doc.new_object_from_str(helvetica).map_err(err)?).map_err(err)?,
                    Some(c) => c.font(doc)?,
                };
                fonts.push((key, f.try_clone().map_err(err)?));
                f
            }
        };
        font_dict.dict_put(name(key), font).map_err(err)?;
    }
    let mut res = doc.new_dict().map_err(err)?;
    res.dict_put("Font", font_dict).map_err(err)?;
    ap.dict_put("Resources", res).map_err(err)?;
    Ok(())
}

/// A private file for MuPDF to write to, removed when dropped.
struct TempFile(PathBuf);

impl TempFile {
    fn new() -> Result<TempFile, String> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir();
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("vidf-{}-{n}.pdf", std::process::id()));
            match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
                Ok(_) => return Ok(TempFile(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 1000 => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Note text that MuPDF can draw. It draws a dot for a letter Helvetica
/// lacks, but Chinese, Japanese and Korean need a font that ViDF is built
/// without, and MuPDF then fails to draw the note at all; so these get the
/// dot here, and `draw_note` draws the note again.
fn drawable(text: &str) -> String {
    text.chars().map(|c| if cjk(c) { '·' } else { c }).collect()
}

/// `base` followed by an incremental update holding `annots`, and
/// `canvas` if given, rather than the canvas of `base`.
fn with_annots(base: &[u8], annots: &[Annot], canvas: Option<&[Item]>) -> Result<Vec<u8>, String> {
    annotate(base, annots, canvas, |text| text.chars().any(cjk))
}

/// As `with_annots`, ViDF drawing the notes whose text is `own`, and
/// MuPDF the rest.
fn annotate(base: &[u8], annots: &[Annot], canvas: Option<&[Item]>, own: fn(&str) -> bool) -> Result<Vec<u8>, String> {
    let mut doc = PdfDocument::from_bytes(base).map_err(err)?;
    let mut fonts = Vec::new();
    let locale = Collection::locale();
    if !doc.can_be_saved_incrementally() {
        return Err(DAMAGED.into());
    }
    // What would not read back is not the file's fault.
    if let Some(items) = canvas {
        match canvas::decode(&canvas::encode(items)).and_then(|back| clips_on_pages(&doc, &back).map(|()| back)) {
            Ok(back) if back == items => {}
            Ok(_) => return Err("the canvas would not read back as it is".into()),
            Err(e) => return Err(format!("the canvas cannot be written ({e})")),
        }
    }
    let base_len = base.len();
    let base_obj = PdfObject::new_int(i32::try_from(base_len).map_err(err)?).map_err(err)?;
    let hash_obj = PdfObject::new_string(&format!("{:016x}", hash(base))).map_err(err)?;
    let mut pages = std::collections::HashMap::new();
    for (i, a) in annots.iter().enumerate() {
        if !pages.contains_key(&a.page) {
            pages.insert(a.page, doc.load_pdf_page(a.page as i32).map_err(err)?);
        }
        let page = pages.get_mut(&a.page).unwrap();
        let mut an = match &a.kind {
            AnnotKind::Highlight { quads } => {
                let mut an = page.create_annotation(PdfAnnotationType::Highlight).map_err(err)?;
                an.set_color(rgb(a.color)).map_err(err)?;
                an.set_quad_points(quads.iter().map(to_mupdf_quad).collect::<Vec<_>>()).map_err(err)?;
                an
            }
            AnnotKind::Note { at, width, text, size, anchor } => {
                let mut an = page.create_annotation(PdfAnnotationType::FreeText).map_err(err)?;
                let r = note_rect(*at, *width, text, *size);
                an.set_rect(mupdf::Rect::new(r.min.x, r.min.y, r.max.x, r.max.y)).map_err(err)?;
                // MuPDF draws the appearance from this, wrapped as ViDF
                // shows it: the lines fit, so MuPDF wraps none of them.
                an.set_contents(&drawable(&wrap(text, *width, *size).join("\n"))).map_err(err)?;
                an.set_default_appearance(NOTE_FONT, *size, Some(rgb(a.color))).map_err(err)?;
                an.set_border_width(0.0).map_err(err)?;
                // MuPDF adds a callout line from nowhere when the rect is set.
                match anchor {
                    Some(anchor) => set_callout(&mut an, page, &doc, r, *anchor)?,
                    None => an.object().dict_delete("CL").map_err(err)?,
                }
                an
            }
        };
        an.set_author(AUTHOR).map_err(err)?;
        let mut obj = an.object();
        obj.dict_put("NM", PdfObject::new_string(&format!("{NAME_PREFIX}{i}")).map_err(err)?).map_err(err)?;
        obj.dict_put(BASE_KEY, base_obj.try_clone().map_err(err)?).map_err(err)?;
        obj.dict_put(HASH_KEY, hash_obj.try_clone().map_err(err)?).map_err(err)?;
        if !an.update().map_err(err)? {
            return Err(format!("could not create the appearance of annotation {}", i + 1));
        }
        if let AnnotKind::Note { width, text, size, .. } = &a.kind {
            if own(text) {
                let lines = wrap(text, *width, *size).join("\n");
                draw_note(&mut doc, &mut fonts, &an.object(), &lines, *size, a.color, &locale)?;
            } else {
                fill_note_background(&an.object())?;
            }
            // Drawn, the note gets its own text back; set this way, MuPDF
            // does not draw it again.
            obj.dict_put("Contents", PdfObject::new_string(text).map_err(err)?).map_err(err)?;
        }
    }
    drop(pages);
    if let Some(items) = canvas {
        put_canvas(&mut doc, items, &base_obj, &hash_obj)?;
    }
    let tmp = TempFile::new()?;
    let mut opts = PdfWriteOptions::default();
    opts.set_incremental(true);
    // The canvas, as text, takes a quarter of the room deflated; so do
    // the appearances of notes.
    opts.set_compress(true);
    doc.save_with_options(tmp.0.to_str().ok_or("non UTF-8 temporary directory")?, opts).map_err(err)?;
    let out = fs::read(&tmp.0).map_err(err)?;
    // Saving loads every object, and if one is damaged MuPDF repairs the
    // file and drops the annotations without an error.
    let back = PdfDocument::from_bytes(&out).map_err(err)?;
    let written = out.len() > base_len
        && out[..base_len] == *base
        && own_update(&back, &out).is_ok_and(|(len, own, _, own_canvas)| {
            len == base_len && own.len() == annots.len() && own_canvas == canvas.is_some()
        })
        && canvas.is_none_or(|items| read_canvas(&back).is_ok_and(|back| back == items));
    if !written || !doc.can_be_saved_incrementally() {
        return Err(DAMAGED.into());
    }
    Ok(out)
}

/// Puts `items` in the catalog of `doc` as ViDF's private data, recording
/// the base as an annotation does, and keeping the private data of other
/// programs.
fn put_canvas(doc: &mut PdfDocument, items: &[Item], base: &PdfObject, hash: &PdfObject) -> Result<(), String> {
    let mut info = doc.new_dict().map_err(err)?;
    info.dict_put(BASE_KEY, base.try_clone().map_err(err)?).map_err(err)?;
    info.dict_put(HASH_KEY, hash.try_clone().map_err(err)?).map_err(err)?;
    let data = Buffer::from_bytes(canvas::encode(items).as_bytes()).map_err(err)?;
    let stream = doc.add_stream(&data, Some(&info), false).map_err(err)?;
    let mut ours = doc.new_dict().map_err(err)?;
    ours.dict_put("LastModified", PdfObject::new_string(&pdf_date(std::time::SystemTime::now())).map_err(err)?).map_err(err)?;
    ours.dict_put("Private", stream).map_err(err)?;
    let mut catalog = doc.catalog().map_err(err)?;
    let mut pieces = match catalog.get_dict("PieceInfo").map_err(err)? {
        Some(p) if p.is_dict().map_err(err)? => p.copy_dict().map_err(err)?,
        _ => doc.new_dict().map_err(err)?,
    };
    pieces.dict_put(PIECE_KEY, ours).map_err(err)?;
    catalog.dict_put("PieceInfo", pieces).map_err(err)
}

/// `t` as a date in a PDF, in UTC.
fn pdf_date(t: std::time::SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // From days since 1970 to the civil calendar, as Howard Hinnant's
    // `civil_from_days`, in years from 1 March of year 0.
    let (days, rest) = (secs / 86400 + 719_468, secs % 86400);
    let (era, doe) = (days / 146_097, days % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = era * 400 + yoe + u64::from(m <= 2);
    format!("D:{y:04}{m:02}{d:02}{:02}{:02}{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

/// Replaces everything in `file` after `at` by `tail`. The bytes before
/// `at` are never written, so links, ownership and permissions stay as
/// they are.
fn write_tail(file: &mut File, at: usize, tail: &[u8]) -> io::Result<()> {
    let at = at as u64;
    file.seek(SeekFrom::Start(at))?;
    file.write_all(tail)?;
    file.set_len(at + tail.len() as u64)?;
    file.sync_data()
}

/// Replaces the ViDF update of the file at `path` with one holding `annots`,
/// and `canvas` if given, rather than the canvas of the original part.
/// With neither, the original file is restored exactly. Nothing is
/// written if the file no longer matches `stamp`, which is then updated to
/// what was written.
pub fn save(path: &Path, base_len: usize, annots: &[Annot], canvas: Option<&[Item]>, stamp: &mut Stamp) -> Result<(), String> {
    let mut file = OpenOptions::new().read(true).write(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(err)?;
    if Stamp::of(&bytes) != *stamp || bytes.len() < base_len {
        return Err("another program changed the file since ViDF read it; reopen it to annotate".into());
    }
    let tail = match (annots, canvas) {
        ([], None) => Vec::new(),
        _ => with_annots(&bytes[..base_len], annots, canvas)?.split_off(base_len),
    };
    if tail != bytes[base_len..] {
        if let Err(e) = write_tail(&mut file, base_len, &tail) {
            // Rather than leave half an update, go back to the original.
            return Err(match file.set_len(base_len as u64) {
                Ok(()) => {
                    *stamp = Stamp::of(&bytes[..base_len]);
                    format!("{e}; the file is the original again, without annotations")
                }
                Err(_) => e.to_string(),
            });
        }
        bytes.truncate(base_len);
        bytes.extend_from_slice(&tail);
        *stamp = Stamp::of(&bytes);
    }
    Ok(())
}

/// Removes the ViDF update of the file at `path`. Returns how many
/// annotations were removed, whether a canvas was, and a warning if older
/// ViDF annotations or an older canvas keep the file from being the
/// original.
pub fn clear(path: &Path) -> Result<(usize, bool, Option<String>), String> {
    let mut o = open(path)?;
    if !o.annots.is_empty() || o.own_canvas {
        save(path, o.base_len, &[], None, &mut o.stamp)?;
    }
    let mut warnings = Vec::new();
    if o.stale > 0 {
        warnings.push(stale_warning(o.stale));
    }
    if o.stale_canvas {
        warnings.push("an older ViDF canvas stays: another program modified the file".into());
    }
    Ok((o.annots.len(), o.own_canvas, (!warnings.is_empty()).then(|| warnings.join("; "))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annot::natural_width;
    use crate::geom::Vec2;

    /// Path of a small sample PDF; set `VIDF_TEST_PDF` to override.
    fn sample() -> Option<PathBuf> {
        let p = std::env::var_os("VIDF_TEST_PDF")
            .map(PathBuf::from)
            .unwrap_or_else(|| "/usr/share/doc/argon2-20190702-r1/argon2-specs.pdf".into());
        p.exists().then_some(p)
    }

    fn test_dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vidf-test-{}-{test}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A copy of the sample PDF in a directory of its own.
    fn scratch(test: &str) -> Option<(PathBuf, PathBuf)> {
        let Some(src) = sample() else {
            eprintln!("no sample PDF; skipping");
            return None;
        };
        let dir = test_dir(test);
        let path = dir.join("paper.pdf");
        fs::copy(&src, &path).unwrap();
        Some((dir, path))
    }

    /// A note just wide enough for `text`, in whole points, which read
    /// back as they were written.
    fn note(text: &str) -> Annot {
        Annot {
            page: 0,
            color: [0.8, 0.1, 0.1],
            kind: AnnotKind::Note { at: Vec2::new(50.0, 60.0), width: natural_width(text, 9.0).ceil(), text: text.into(), size: 9.0, anchor: None },
        }
    }

    #[test]
    fn save_and_clear_round_trip() {
        let Some((dir, path)) = scratch("round-trip") else { return };
        let original = fs::read(&path).unwrap();

        let mut opened = open(&path).unwrap();
        assert!(opened.annots.is_empty());
        let text = extract_text(&opened.doc, 0).unwrap();
        let quad = Quad::enclosing(text.glyphs[..4].iter().map(|g| &g.quad)).unwrap();
        let annots = vec![
            Annot { page: 0, color: [1.0, 0.89, 0.2], kind: AnnotKind::Highlight { quads: vec![quad] } },
            note("needs a citation"),
        ];
        save(&path, opened.base_len, &annots, None, &mut opened.stamp).unwrap();
        drop(opened);

        let annotated = fs::read(&path).unwrap();
        assert!(annotated.len() > original.len());
        assert_eq!(&annotated[..original.len()], &original[..]);

        // Reopening finds our annotations and the original length.
        let mut reopened = open(&path).unwrap();
        assert_eq!(reopened.base_len, original.len());
        assert_eq!(reopened.annots.len(), 2);
        assert_eq!(reopened.annots[1].kind, annots[1].kind);
        match &reopened.annots[0].kind {
            AnnotKind::Highlight { quads } => assert!((quads[0].ul - quad.ul).length() < 0.01),
            k => panic!("unexpected {k:?}"),
        }

        // Saving again replaces the update instead of stacking another one.
        save(&path, reopened.base_len, &annots[..1], None, &mut reopened.stamp).unwrap();
        let resaved = fs::read(&path).unwrap();
        assert!(resaved.len() < annotated.len());
        assert_eq!(open(&path).unwrap().annots.len(), 1);

        // Clearing restores the original bytes, and then has nothing to do.
        assert_eq!(clear(&path).unwrap(), (1, false, None));
        assert_eq!(fs::read(&path).unwrap(), original);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(clear(&path).unwrap(), (0, false, None));
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The lines of text on page 0 as any viewer draws them, annotations
    /// included.
    fn shown_lines(path: &Path) -> Vec<String> {
        let full = PdfDocument::open(path.to_str().unwrap()).unwrap();
        let list = full.load_page(0).unwrap().to_display_list(true).unwrap();
        let tp = list.to_text_page(TextPageFlags::empty()).unwrap();
        let mut lines = Vec::new();
        for block in tp.blocks() {
            for line in block.lines() {
                lines.push(line.chars().filter_map(|c| c.char()).collect());
            }
        }
        lines
    }

    #[test]
    fn other_viewers_show_non_ascii_notes() {
        let Some((dir, path)) = scratch("non-ascii") else { return };
        let mut opened = open(&path).unwrap();
        let text = "café “quoted” – naïve";
        save(&path, opened.base_len, &[note(text)], None, &mut opened.stamp).unwrap();
        let shown = shown_lines(&path).concat();
        assert!(shown.contains(text), "{text:?} not drawn; got {:?}", &shown[shown.len().saturating_sub(80)..]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The appearance streams of the notes on page 0 of `pdf`, and the
    /// names of the fonts each uses.
    fn note_appearances(pdf: &[u8]) -> Vec<(String, Vec<String>)> {
        let doc = PdfDocument::from_bytes(pdf).unwrap();
        let page = doc.load_pdf_page(0).unwrap();
        let notes = page.annotations().filter(|a| a.r#type().unwrap() == PdfAnnotationType::FreeText);
        let appearances = notes.map(|a| {
            let (ap, _) = note_appearance(&a.object()).unwrap();
            // Text in Helvetica is in its own encoding.
            let stream = String::from_utf8_lossy(&ap.read_stream().unwrap()).into_owned();
            let fonts = ap.get_dict("Resources").unwrap().unwrap().get_dict("Font").unwrap().unwrap();
            let names = (0..fonts.dict_len().unwrap() as i32).map(|i| fonts.get_dict_key(i).unwrap().unwrap().as_name().unwrap());
            (stream, names.map(|n| String::from_utf8(n.to_vec()).unwrap()).collect())
        });
        appearances.collect()
    }

    #[test]
    fn notes_draw_chinese_japanese_and_korean_from_adobe_collections() {
        let base = classic_pdf(0);
        // Followed by another note, which must not make MuPDF draw the first again.
        // Kana makes the collection Japanese whatever the locale.
        let annots = [note("see 日本の and 한국어, ×😀"), note("next")];
        let pdf = with_annots(&base, &annots, None).unwrap();
        // ViDF reads the text back as it was written...
        let doc = PdfDocument::from_bytes(&pdf).unwrap();
        assert_eq!(own_update(&doc, &pdf).unwrap().1, annots);
        // ...and draws Hangul from Korea1, other such letters from one
        // collection, and a dot for a letter none has.
        let notes = note_appearances(&pdf);
        let runs = "/Helv 9 Tf <73656520> Tj\n/Japan1 9 Tf <65e5672c306e> Tj\n/Helv 9 Tf <20616e6420> Tj\n\
                    /Korea1 9 Tf <d55cad6dc5b4> Tj\n/Helv 9 Tf <2c20d7b7> Tj\n";
        assert!(notes[0].0.contains(runs), "{}", notes[0].0);
        assert_eq!(notes[0].1, ["Helv", "Japan1", "Korea1"]);
        // A note MuPDF can draw is drawn by it.
        assert!(notes[1].0.contains("(next) Tj"), "{}", notes[1].0);
    }

    #[test]
    fn notes_refer_to_the_descriptors_of_their_fonts() {
        // As PDF requires of a CIDFont, its descriptor is an object of its own.
        let pdf = with_annots(&classic_pdf(0), &[note("日本の")], None).unwrap();
        let doc = PdfDocument::from_bytes(&pdf).unwrap();
        let annot = doc.load_pdf_page(0).unwrap().annotations().next().unwrap();
        let (ap, _) = note_appearance(&annot.object()).unwrap();
        let font = ap.get_dict("Resources").unwrap().unwrap().get_dict("Font").unwrap().unwrap().get_dict("Japan1").unwrap().unwrap();
        let cid_font = font.get_dict("DescendantFonts").unwrap().unwrap().get_array(0).unwrap().unwrap();
        assert!(cid_font.get_dict("FontDescriptor").unwrap().unwrap().is_indirect().unwrap());
    }

    #[test]
    fn notes_draw_a_dot_for_hangul_korea1_lacks() {
        // A syllable, then one of old Hangul, in jamo that no collection has.
        let pdf = with_annots(&classic_pdf(0), &[note("가 \u{1112}\u{119e}\u{11ab}")], None).unwrap();
        let notes = note_appearances(&pdf);
        assert!(notes[0].0.contains("/Korea1 9 Tf <ac00> Tj\n/Helv 9 Tf <20b7b7b7> Tj\n"), "{}", notes[0].0);
    }

    #[test]
    fn notes_write_letters_as_their_fonts_encode_them() {
        // A letter beyond the BMP in two UTF-16 units, and the delimiters
        // of strings as any other byte.
        let pdf = with_annots(&classic_pdf(0), &[note("𠀋の (\\)")], None).unwrap();
        let notes = note_appearances(&pdf);
        assert!(notes[0].0.contains("/Japan1 9 Tf <d840dc0b306e> Tj\n/Helv 9 Tf <20285c29> Tj\n"), "{}", notes[0].0);
    }

    #[test]
    fn notes_are_laid_out_as_mupdf_lays_them_out() {
        laid_out_as_mupdf(classic_pdf(0));
        // MuPDF turns the text on a page turned a quarter.
        laid_out_as_mupdf(turned_pdf());
    }

    /// Checks that ViDF draws notes on page 0 of `base` as MuPDF does.
    fn laid_out_as_mupdf(base: Vec<u8>) {
        let mut wrapped = note("wrapped onto lines, with a line to what it is about");
        if let AnnotKind::Note { at, width, anchor, .. } = &mut wrapped.kind {
            (*at, *width, *anchor) = (Vec2::new(300.0, 60.0), 60.0, Some(Vec2::new(100.0, 70.0)));
        }
        let annots = [note("Wide café “q”\n\nthird line"), wrapped, note("x")];
        // Each letter drawn on page 0, and where.
        let drawn = |pdf: &[u8]| {
            let doc = PdfDocument::from_bytes(pdf).unwrap();
            let list = doc.load_page(0).unwrap().to_display_list(true).unwrap();
            let tp = list.to_text_page(TextPageFlags::empty()).unwrap();
            let mut chars = Vec::new();
            for block in tp.blocks() {
                for line in block.lines() {
                    chars.extend(line.chars().map(|c| (c.char(), c.origin().x, c.origin().y, c.size())));
                }
            }
            chars
        };
        let (by_mupdf, by_own) = (with_annots(&base, &annots, None).unwrap(), annotate(&base, &annots, None, |_| true).unwrap());
        // The same box and line under the text.
        let under = |pdf: &[u8]| -> Vec<String> {
            note_appearances(pdf).into_iter().map(|(s, _)| s[..s.find("BT\n").unwrap()].to_owned()).collect()
        };
        assert_eq!(under(&by_own), under(&by_mupdf));
        assert!(under(&by_own)[1].contains(" l\nS\n"), "{:?}", under(&by_own)[1]);
        let (mupdf, own) = (drawn(&by_mupdf), drawn(&by_own));
        assert!(mupdf.iter().any(|c| c.0 == Some('é')));
        assert_eq!(mupdf.len(), own.len());
        for (m, o) in mupdf.iter().zip(&own) {
            assert!(m.0 == o.0 && (m.1 - o.1).abs() < 0.01 && (m.2 - o.2).abs() < 0.01 && m.3 == o.3, "{m:?} {o:?}");
        }
    }

    #[test]
    fn notes_pick_the_collection_that_has_their_letters() {
        use Collection::*;
        // Han letters as the locale's language draws them, Japanese by default.
        assert_eq!(Collection::of("漢字", "en_US.UTF-8"), Japan1);
        assert_eq!(Collection::of("漢字", "zh_CN.UTF-8"), Gb1);
        assert_eq!(Collection::of("漢字", "zh_TW.UTF-8"), Cns1);
        assert_eq!(Collection::of("漢字", "ko_KR.UTF-8"), Korea1);
        // Japanese for kana, and Hangul aside.
        assert_eq!(Collection::of("かな漢字 한국어", "zh_CN.UTF-8"), Japan1);
        // But one that has them all: Japan1 lacks 记.
        assert_eq!(Collection::of("中文笔记", "en_US.UTF-8"), Gb1);
        assert_eq!(Collection::of("中文笔记", "zh_TW.UTF-8"), Gb1);
    }

    #[test]
    fn notes_keep_a_line_to_their_anchor() {
        let base = classic_pdf(0);
        let anchor = Vec2::new(40.0, 180.0);
        let width = natural_width("why?", 9.0).ceil();
        let kind = AnnotKind::Note { at: Vec2::new(200.0, 150.0), width, text: "why?".into(), size: 9.0, anchor: Some(anchor) };
        let annots = [Annot { page: 0, color: [0.8, 0.1, 0.1], kind }];
        let out = with_annots(&base, &annots, None).unwrap();
        let doc = PdfDocument::from_bytes(&out).unwrap();
        assert_eq!(own_update(&doc, &out).unwrap().1, annots);
        // Drawn by MuPDF as by other viewers, from the anchor to the note,
        // whose box alone is filled. With no border, the line is a hairline.
        let scale = 4.0;
        let (w, _, px) = render(&doc, 0, scale, |p| p).unwrap();
        let at = |x: f32, y: f32| px[(y * scale) as usize * w as usize + (x * scale) as usize];
        let rect = note_rect(Vec2::new(200.0, 150.0), width, "why?", 9.0);
        let end = leader_end(rect, anchor);
        let mid = (anchor + end) / 2.0;
        let near = (-2..=2).flat_map(|dx| (-2..=2).map(move |dy| (dx as f32 / scale, dy as f32 / scale)));
        assert!(near.map(|(dx, dy)| at(mid.x + dx, mid.y + dy)).any(|p| p[1] < 230), "no line at {mid}");
        assert_eq!(at(mid.x, mid.y - 10.0), [255; 3]);
        // Past the end of the text.
        assert_eq!(at(rect.max.x - 1.0, rect.max.y - 1.0)[2], (NOTE_FILL[2] * 255.0).round() as u8);
    }

    /// `classic_pdf(0)` with its page turned a quarter, and its media box
    /// away from the origin.
    fn turned_pdf() -> Vec<u8> {
        let doc = PdfDocument::from_bytes(&classic_pdf(0)).unwrap();
        let mut page = doc.find_page(0).unwrap();
        let mut media = doc.new_array().unwrap();
        for v in [100, 50, 400, 250] {
            media.array_push(PdfObject::new_int(v).unwrap()).unwrap();
        }
        page.dict_put("MediaBox", media).unwrap();
        page.dict_put("Rotate", PdfObject::new_int(90).unwrap()).unwrap();
        let mut out = Vec::new();
        doc.write_to(&mut out).unwrap();
        out
    }

    #[test]
    fn notes_keep_their_place_on_turned_pages() {
        let (at, anchor, text) = (Vec2::new(110.5, 40.25), Vec2::new(30.5, 200.75), "why?");
        let width = natural_width(text, 9.0) + 0.3;
        let kind = AnnotKind::Note { at, width, text: text.into(), size: 9.0, anchor: Some(anchor) };
        let out = with_annots(&turned_pdf(), &[Annot { page: 0, color: [0.8, 0.1, 0.1], kind }], None).unwrap();
        let doc = PdfDocument::from_bytes(&out).unwrap();
        let AnnotKind::Note { at: a, width: w, anchor: Some(p), .. } = own_update(&doc, &out).unwrap().1[0].kind else {
            panic!("no anchor read back");
        };
        // MuPDF's own setter for the line would put it elsewhere on such a
        // page, as it maps the points the wrong way.
        assert!((a - at).length() < 1e-3 && (w - width).abs() < 1e-3 && (p - anchor).length() < 1e-3, "{a} {w} {p}");
        let scale = 4.0;
        let (pw, _, px) = render(&doc, 0, scale, |p| p).unwrap();
        let at = |x: f32, y: f32| px[(y * scale) as usize * pw as usize + (x * scale) as usize];
        let rect = note_rect(a, w, text, 9.0);
        let mid = (anchor + leader_end(rect, anchor)) / 2.0;
        let near = (-2..=2).flat_map(|dx| (-2..=2).map(move |dy| (dx as f32 / scale, dy as f32 / scale)));
        assert!(near.map(|(dx, dy)| at(mid.x + dx, mid.y + dy)).any(|p| p[1] < 230), "no line at {mid}");
        assert_eq!(at(rect.max.x - 1.0, rect.max.y - 1.0)[2], (NOTE_FILL[2] * 255.0).round() as u8);
    }

    #[test]
    fn notes_take_any_text() {
        let base = classic_pdf(0);
        let text: Vec<char> = ('\u{20}'..=char::MAX).filter(|c| !c.is_control()).collect();
        for chunk in text.chunks(1 << 16) {
            let text: String = chunk.iter().collect();
            if let Err(e) = with_annots(&base, &[note(&text)], None) {
                panic!("{e}: from {:?} to {:?}", chunk[0], chunk[chunk.len() - 1]);
            }
        }
    }

    #[test]
    fn notes_are_drawn_wrapped() {
        let Some((dir, path)) = scratch("wrapped") else { return };
        let mut opened = open(&path).unwrap();
        let mut narrow = note("first line\nand the second");
        if let AnnotKind::Note { width, .. } = &mut narrow.kind {
            *width = natural_width("the second", 9.0).ceil();
        }
        save(&path, opened.base_len, &[narrow.clone()], None, &mut opened.stamp).unwrap();
        let shown = shown_lines(&path);
        for line in ["first line", "and the", "second"] {
            assert!(shown.iter().any(|l| l == line), "{line:?} not drawn; got {:?}", &shown[shown.len() - 4..]);
        }
        // With the text as written.
        assert_eq!(open(&path).unwrap().annots, [narrow]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn notes_fit_wide_letters() {
        let Some((dir, path)) = scratch("wide") else { return };
        let mut opened = open(&path).unwrap();
        save(&path, opened.base_len, &[note("WWW MMM WWW MMM\nsecond line here")], None, &mut opened.stamp).unwrap();
        // Neither wrapped nor clipped by the note's box.
        let shown = shown_lines(&path);
        for line in ["WWW MMM WWW MMM", "second line here"] {
            assert!(shown.iter().any(|l| l == line), "{line:?} not drawn; got {:?}", &shown[shown.len() - 3..]);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saving_keeps_links_and_permissions() {
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
        let Some((dir, path)) = scratch("links") else { return };
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let (link, hard) = (dir.join("link.pdf"), dir.join("hard.pdf"));
        symlink(&path, &link).unwrap();
        fs::hard_link(&path, &hard).unwrap();
        let mut opened = open(&link).unwrap();
        save(&link, opened.base_len, &[note("x")], None, &mut opened.stamp).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(meta.nlink(), 2);
        assert_eq!(open(&hard).unwrap().annots.len(), 1);
        // A read-only file is left alone.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(save(&path, opened.base_len, &[], None, &mut opened.stamp).is_err());
        assert_eq!(open(&path).unwrap().annots.len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Appends an update with an annotation, as another program would.
    fn annotate_elsewhere(path: &Path) {
        let path = path.to_str().unwrap();
        let doc = PdfDocument::open(path).unwrap();
        let mut page = doc.load_pdf_page(0).unwrap();
        let mut an = page.create_annotation(PdfAnnotationType::Square).unwrap();
        an.set_rect(mupdf::Rect::new(10.0, 10.0, 40.0, 40.0)).unwrap();
        an.update().unwrap();
        drop(page);
        let mut opts = PdfWriteOptions::default();
        opts.set_incremental(true);
        doc.save_with_options(path, opts).unwrap();
    }

    #[test]
    fn keeps_updates_appended_by_other_programs() {
        let Some((dir, path)) = scratch("appended") else { return };
        let mut opened = open(&path).unwrap();
        save(&path, opened.base_len, &[note("first")], None, &mut opened.stamp).unwrap();
        drop(opened);
        annotate_elsewhere(&path);
        let theirs = fs::read(&path).unwrap();

        // The old ViDF annotations are part of the other program's revision now.
        let mut opened = open(&path).unwrap();
        assert!(opened.annots.is_empty());
        assert_eq!(opened.base_len, theirs.len());
        assert!(opened.warning.is_some());
        save(&path, opened.base_len, &[note("second")], None, &mut opened.stamp).unwrap();
        drop(opened);
        assert_eq!(&fs::read(&path).unwrap()[..theirs.len()], &theirs[..]);
        let opened = open(&path).unwrap();
        assert_eq!(opened.annots, [note("second")]);
        drop(opened);
        // Clearing removes the new annotation but warns about the old one.
        let (removed, _, warning) = clear(&path).unwrap();
        assert_eq!(removed, 1);
        assert!(warning.is_some());
        assert_eq!(fs::read(&path).unwrap(), theirs);
        fs::remove_dir_all(&dir).unwrap();
    }

    fn text_item(text: &str) -> Item {
        Item::Text { at: Vec2::new(-20.0, 15.5), text: text.into(), size: 12.0, color: [0.1, 0.3, 0.8] }
    }

    /// The text of every page and the number of annotations on each, as
    /// any viewer shows them.
    fn shown_pages(path: &Path) -> Vec<(String, usize)> {
        let doc = PdfDocument::open(path.to_str().unwrap()).unwrap();
        (0..doc.page_count().unwrap())
            .map(|i| {
                let page = doc.load_pdf_page(i).unwrap();
                let list = doc.load_page(i).unwrap().to_display_list(true).unwrap();
                let text = list.to_text_page(TextPageFlags::empty()).unwrap();
                let chars = text.blocks().flat_map(|b| b.lines().flat_map(|l| l.chars().filter_map(|c| c.char()).collect::<Vec<_>>()).collect::<Vec<_>>());
                (chars.collect(), page.annotations().count())
            })
            .collect()
    }

    #[test]
    fn the_canvas_is_kept_where_other_viewers_ignore_it() {
        let Some((dir, path)) = scratch("canvas") else { return };
        let original = fs::read(&path).unwrap();
        let shown = shown_pages(&path);
        let mut opened = open(&path).unwrap();
        assert_eq!(opened.canvas, Ok(vec![]));
        let items = vec![text_item("first\nline"), text_item("日本語")];
        save(&path, opened.base_len, &[], Some(&items), &mut opened.stamp).unwrap();
        drop(opened);

        // An update of ViDF's own, which nothing shows on any page.
        let written = fs::read(&path).unwrap();
        assert_eq!(&written[..original.len()], &original[..]);
        assert_eq!(shown_pages(&path), shown);
        let mut opened = open(&path).unwrap();
        assert_eq!((opened.base_len, opened.own_canvas), (original.len(), true));
        assert_eq!((opened.canvas.clone(), opened.base_canvas.clone()), (Ok(items.clone()), Ok(vec![])));

        // With annotations, and kept as it was, the canvas goes too.
        save(&path, opened.base_len, &[note("x")], Some(&items), &mut opened.stamp).unwrap();
        let reopened = open(&path).unwrap();
        assert_eq!((reopened.annots.len(), &reopened.canvas), (1, &Ok(items.clone())));
        drop(reopened);
        // Not written, the canvas is the original's again: none.
        save(&path, opened.base_len, &[note("x")], None, &mut opened.stamp).unwrap();
        assert_eq!(open(&path).unwrap().canvas, Ok(vec![]));
        save(&path, opened.base_len, &[], Some(&items), &mut opened.stamp).unwrap();
        drop(opened);
        assert_eq!(clear(&path).unwrap(), (0, true, None));
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_canvas_keeps_the_private_data_of_other_programs() {
        let doc = PdfDocument::from_bytes(&classic_pdf(0)).unwrap();
        let theirs = doc.new_object_from_str("<< /LastModified (D:20200101000000Z) /Private 42 >>").unwrap();
        let mut pieces = doc.new_dict().unwrap();
        pieces.dict_put("Other", theirs).unwrap();
        doc.catalog().unwrap().dict_put("PieceInfo", pieces).unwrap();
        let tmp = TempFile::new().unwrap();
        doc.save_with_options(tmp.0.to_str().unwrap(), PdfWriteOptions::default()).unwrap();
        let base = fs::read(&tmp.0).unwrap();

        let out = with_annots(&base, &[], Some(&[text_item("ours")])).unwrap();
        let doc = PdfDocument::from_bytes(&out).unwrap();
        let pieces = doc.catalog().unwrap().get_dict("PieceInfo").unwrap().unwrap();
        let other = pieces.get_dict("Other").unwrap().unwrap().get_dict("Private").unwrap().unwrap();
        assert_eq!(other.as_int().unwrap(), 42);
        let ours = pieces.get_dict(PIECE_KEY).unwrap().unwrap();
        let date = ours.get_dict("LastModified").unwrap().unwrap().as_string().unwrap();
        assert!(date.starts_with("D:20") && date.ends_with('Z') && date.len() == 17, "{date}");
        assert_eq!(read_canvas(&doc), Ok(vec![text_item("ours")]));
    }

    #[test]
    fn an_older_canvas_stays_on_the_canvas_and_is_written_over() {
        let Some((dir, path)) = scratch("older-canvas") else { return };
        let mut opened = open(&path).unwrap();
        save(&path, opened.base_len, &[], Some(&[text_item("old")]), &mut opened.stamp).unwrap();
        drop(opened);
        annotate_elsewhere(&path);
        let theirs = fs::read(&path).unwrap();

        // Part of the other program's revision now, it is still shown, and
        // is the canvas until written over.
        let mut opened = open(&path).unwrap();
        assert_eq!(opened.base_len, theirs.len());
        assert_eq!((opened.canvas.clone(), opened.base_canvas.clone()), (Ok(vec![text_item("old")]), Ok(vec![text_item("old")])));
        assert!(opened.stale_canvas && !opened.own_canvas);
        save(&path, opened.base_len, &[], Some(&[]), &mut opened.stamp).unwrap();
        drop(opened);
        assert_eq!(open(&path).unwrap().canvas, Ok(vec![]));
        // Clearing takes ViDF's update, and says the older one stays.
        let (removed, canvas, warning) = clear(&path).unwrap();
        assert_eq!((removed, canvas), (0, true));
        assert!(warning.is_some_and(|w| w.contains("canvas")));
        assert_eq!(fs::read(&path).unwrap(), theirs);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_canvas_that_cannot_be_read_is_reported() {
        let doc = PdfDocument::from_bytes(&with_annots(&classic_pdf(0), &[], Some(&[text_item("x")])).unwrap()).unwrap();
        let mut stream = canvas_stream(&doc).unwrap().unwrap();
        stream.write_stream_string("ViDF canvas 9\n").unwrap();
        let tmp = TempFile::new().unwrap();
        let mut opts = PdfWriteOptions::default();
        opts.set_incremental(true);
        doc.save_with_options(tmp.0.to_str().unwrap(), opts).unwrap();
        let mut opened = open(&tmp.0).unwrap();
        assert!(opened.canvas.is_err());
        // Another update than ViDF's holds it, which writing leaves alone.
        assert!(!opened.own_canvas);
        let warning = opened.warning.clone().unwrap();
        assert!(warning.contains("canvas cannot be read") && warning.contains("annotations can be written"), "{warning}");
        save(&tmp.0, opened.base_len, &[note("x")], None, &mut opened.stamp).unwrap();
        let reopened = open(&tmp.0).unwrap();
        assert_eq!((reopened.annots.len(), reopened.canvas.is_err()), (1, true));
    }

    #[test]
    fn a_canvas_is_ours_only_with_the_hash_of_its_base() {
        let doc = PdfDocument::from_bytes(&classic_pdf(0)).unwrap();
        let mut info = doc.new_dict().unwrap();
        info.dict_put(BASE_KEY, PdfObject::new_int(100).unwrap()).unwrap();
        assert_eq!(canvas_base(&info), None);
        info.dict_put(HASH_KEY, PdfObject::new_string("00000000000000ff").unwrap()).unwrap();
        assert_eq!(canvas_base(&info), Some(Base { len: 100, hash: Some(255) }));
    }

    #[test]
    fn a_canvas_that_cannot_be_written_is_said_to_be_so() {
        // Not that the PDF is damaged, as for a note it would be.
        let base = classic_pdf(0);
        let huge = Item::Text { at: Vec2::ZERO, text: "W".into(), size: f32::INFINITY, color: [0.0; 3] };
        let rect = crate::geom::Rect { min: Vec2::ZERO, max: Vec2::ONE };
        let elsewhere = Item::Clip { page: 1, rect, at: Vec2::ZERO, scale: 1.0 };
        for item in [huge, elsewhere.clone()] {
            let e = with_annots(&base, &[note("x")], Some(&[item])).unwrap_err();
            assert!(e.starts_with("the canvas cannot be written"), "{e}");
        }
        // Nor is it read from a PDF without the page.
        let mut doc = PdfDocument::from_bytes(&base).unwrap();
        let (len, hash) = (PdfObject::new_int(1).unwrap(), PdfObject::new_string("0").unwrap());
        put_canvas(&mut doc, &[elsewhere], &len, &hash).unwrap();
        assert_eq!(read_canvas(&doc), Err("a clip of page 2, which the PDF does not have".into()));
    }

    #[test]
    fn areas_render_as_the_page_does_there() {
        let doc = PdfDocument::from_bytes(&classic_pdf(0)).unwrap();
        let (w, _, page) = render(&doc, 0, 2.0, |p| p).unwrap();
        let rect = crate::geom::Rect { min: Vec2::new(10.25, 20.0), max: Vec2::new(60.0, 45.5) };
        let (aw, ah, area) = render_area(&doc, 0, rect, 2.0, |p| p).unwrap();
        // Whole pixels from the corner, as many as cover the area.
        assert_eq!((aw, ah), (100, 51));
        // Where the corner is on whole pixels, the same pixels.
        let rect = crate::geom::Rect { min: Vec2::new(10.0, 20.0), max: Vec2::new(60.0, 45.0) };
        let (aw, ah, area2) = render_area(&doc, 0, rect, 2.0, |p| p).unwrap();
        for y in 0..ah as usize {
            for x in 0..aw as usize {
                assert_eq!(area2[y * aw as usize + x], page[(40 + y) * w as usize + 20 + x], "{x} {y}");
            }
        }
        assert!(area.iter().any(|p| *p != [255; 3]) || area2.iter().all(|p| *p == [255; 3]));
    }

    #[test]
    fn dates_are_written_as_pdf_dates_in_utc() {
        let at = |secs| pdf_date(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs));
        assert_eq!(at(1_793_232_000 + 3600 * 13 + 61), "D:20261029130101Z");
        assert_eq!(at(951_782_400), "D:20000229000000Z");
        assert_eq!(at(0), "D:19700101000000Z");
        assert_eq!(at(4_102_444_799), "D:20991231235959Z");
        assert_eq!(at(4_107_542_399), "D:21000228235959Z");
    }

    #[test]
    fn shows_older_notes_in_chinese_japanese_and_korean() {
        let Some((dir, path)) = scratch("older-cjk") else { return };
        let mut opened = open(&path).unwrap();
        let texts = ["日本語のメモ", "한국어 메모", "中文笔记们"];
        let notes: Vec<_> = texts.iter().enumerate().map(|(i, text)| {
            let mut n = note(text);
            let AnnotKind::Note { at, .. } = &mut n.kind else { unreachable!() };
            at.y += 30.0 * i as f32;
            n
        }).collect();
        save(&path, opened.base_len, &notes, None, &mut opened.stamp).unwrap();
        drop(opened);
        annotate_elsewhere(&path);

        // Drawn by MuPDF now, as part of the original, in fonts it found.
        let opened = open(&path).unwrap();
        assert_eq!(opened.stale, texts.len());
        let list = opened.doc.load_page(0).unwrap().to_display_list(true).unwrap();
        let tp = list.to_text_page(TextPageFlags::empty()).unwrap();
        let mut shown = Vec::new();
        for block in tp.blocks() {
            for line in block.lines() {
                let fonts = line.chars().map(|c| c.font().map(|f| f.name().to_owned()).unwrap_or_default());
                shown.push((line.chars().filter_map(|c| c.char()).collect::<String>(), fonts.collect::<Vec<_>>()));
            }
        }
        for text in texts {
            let Some((_, fonts)) = shown.iter().find(|s| s.0 == text) else { panic!("{text:?} not drawn") };
            assert!(fonts.iter().all(|f| !f.is_empty()), "{text:?} in {fonts:?}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_to_write_over_changes_made_while_open() {
        let Some((dir, path)) = scratch("changed") else { return };
        let mut opened = open(&path).unwrap();
        annotate_elsewhere(&path);
        let theirs = fs::read(&path).unwrap();
        assert!(save(&path, opened.base_len, &[note("x")], None, &mut opened.stamp).is_err());
        assert!(save(&path, opened.base_len, &[], None, &mut opened.stamp).is_err());
        assert_eq!(fs::read(&path).unwrap(), theirs);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A one-page PDF with a classic xref table whose entry for the info
    /// dictionary is off by `skew` bytes. MuPDF only notices that when it
    /// loads every object, which it does while saving.
    fn classic_pdf(skew: usize) -> Vec<u8> {
        let content = "BT /F1 12 Tf 20 100 Td (Hello reviewers) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .into(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
            "<< /Title (sample) >>".into(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        offsets[5] += skew;
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for off in offsets {
            out.extend(format!("{off:010} 00000 n \n").bytes());
        }
        let n = objects.len() + 1;
        out.extend(format!("trailer\n<< /Size {n} /Root 1 0 R /Info 6 0 R >>\nstartxref\n{xref}\n%%EOF\n").bytes());
        out
    }

    #[test]
    fn reports_damaged_files_it_cannot_annotate() {
        let dir = test_dir("damaged");
        let path = dir.join("paper.pdf");
        for (skew, ok) in [(0, true), (7, false)] {
            fs::write(&path, classic_pdf(skew)).unwrap();
            let mut opened = open(&path).unwrap();
            assert_eq!(opened.warning.is_none(), ok);
            assert_eq!(save(&path, opened.base_len, &[note("x")], None, &mut opened.stamp).is_ok(), ok);
            if !ok {
                assert_eq!(fs::read(&path).unwrap(), classic_pdf(skew));
            }
        }
        // A wrong startxref is repaired at once.
        let pdf = String::from_utf8(classic_pdf(0)).unwrap();
        let (head, tail) = pdf.rsplit_once("startxref\n").unwrap();
        fs::write(&path, format!("{head}startxref\n1{tail}")).unwrap();
        assert!(open(&path).unwrap().warning.is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn annotates_files_with_junk_at_the_end() {
        let dir = test_dir("junk");
        let path = dir.join("paper.pdf");
        let mut original = classic_pdf(0);
        original.extend(b"<html>junk</html>\n");
        fs::write(&path, &original).unwrap();
        let mut opened = open(&path).unwrap();
        assert!(opened.warning.is_none());
        save(&path, opened.base_len, &[note("x")], None, &mut opened.stamp).unwrap();
        let opened = open(&path).unwrap();
        assert_eq!((opened.base_len, opened.annots.len()), (original.len(), 1));
        assert_eq!(clear(&path).unwrap(), (1, false, None));
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn eof_detection() {
        assert!(ends_with_eof(b"...%%EOF\r\n"));
        assert!(!ends_with_eof(b"...%%EOF\nxref"));
    }
}
