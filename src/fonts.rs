//! Fonts of the system for what the UI's own fonts lack, such as the
//! Chinese, Japanese and Korean of notes, and for what MuPDF lacks.

use std::sync::{Mutex, OnceLock};

use mupdf::{CjkFontOrdering, Font, FontLoader};
use eframe::egui::{FallbackRequest, FontData, FontDefinitions, FontFamily, FontInsert, FontProvider};
use egui_system_font_provider::SystemFontProvider;
use skrifa::MetadataProvider;
use skrifa::instance::{LocationRef, Size};

/// Ascent and row height of a font, relative to its size.
#[derive(Clone, Copy, Debug)]
struct Metrics {
    ascent: f32,
    row_height: f32,
}

impl Metrics {
    /// As egui reads them.
    fn of(data: &FontData) -> Option<Metrics> {
        let font = skrifa::FontRef::from_index((*data.font).as_ref(), data.index).ok()?;
        let m = font.metrics(Size::unscaled(), LocationRef::default());
        let em = f32::from(m.units_per_em);
        Some(Metrics { ascent: m.ascent / em, row_height: (m.ascent - m.descent + m.leading) / em })
    }

    /// The first font of `family` in egui's own.
    fn first_of(family: &FontFamily) -> Option<Metrics> {
        let defs = FontDefinitions::default();
        Metrics::of(&defs.font_data[defs.families.get(family)?.first()?])
    }
}

/// Fonts of the system, each moved up or down onto the baseline of the
/// first font of its family. egui centres a font for other letters on the
/// row the first font sets: one with a large line gap, as some for Chinese
/// and Japanese have, would ride high above the rest of a line.
pub struct Aligned<P = SystemFontProvider> {
    fonts: P,
    monospace: Option<Metrics>,
    proportional: Option<Metrics>,
}

impl Aligned {
    pub fn system() -> Self {
        Aligned::new(SystemFontProvider::new())
    }
}

impl<P> Aligned<P> {
    fn new(fonts: P) -> Self {
        let monospace = Metrics::first_of(&FontFamily::Monospace);
        let proportional = Metrics::first_of(&FontFamily::Proportional);
        Aligned { fonts, monospace, proportional }
    }
}

impl<P: FontProvider> FontProvider for Aligned<P> {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        let mut insert = self.fonts.font_for(request)?;
        let first = match request.family {
            FontFamily::Monospace => self.monospace,
            _ => self.proportional,
        };
        if let (Some(first), Some(own)) = (first, Metrics::of(&insert.data)) {
            // egui puts its baseline at its ascent and half the difference
            // of the rows below the top.
            let baseline = own.ascent + 0.5 * (first.row_height - own.row_height);
            insert.data.tweak.y_offset_factor = first.ascent - baseline;
            // Moved for one family, so named apart from the same font
            // moved for another.
            insert.name = format!("{}:{:?}", insert.name, request.family);
        }
        Some(insert)
    }
}

/// Whether the first monospace font of egui's own, which notes are shown
/// in, has `c`. What it lacks is drawn from other fonts, at their widths.
pub fn monospace_has(c: char) -> bool {
    static HAS: OnceLock<Vec<u32>> = OnceLock::new();
    let has = HAS.get_or_init(|| {
        let defs = FontDefinitions::default();
        let Some(data) = defs.families.get(&FontFamily::Monospace).and_then(|f| f.first()).map(|f| &defs.font_data[f]) else {
            return Vec::new();
        };
        let Ok(font) = skrifa::FontRef::from_index((*data.font).as_ref(), data.index) else { return Vec::new() };
        let mut has: Vec<u32> = font.charmap().mappings().map(|(c, _)| c).collect();
        has.sort_unstable();
        has
    });
    has.binary_search(&u32::from(c)).is_ok()
}

/// Fonts of the system for the Chinese, Japanese and Korean of PDFs that
/// name a font but embed none, as ViDF writes notes: MuPDF here has no
/// such fonts of its own, and without one draws their letters as bytes
/// of a Latin font. The same fonts as the UI's, found as for the UI.
#[derive(Default)]
pub struct ForPdf {
    fonts: OnceLock<SystemFontProvider>,
    found: Mutex<Vec<(CjkFontOrdering, Option<FontData>)>>,
}

impl ForPdf {
    fn find(&self, ordering: CjkFontOrdering) -> Option<FontData> {
        // A letter only the language of each collection writes, or writes
        // in its own form, to find a font for that language.
        let letter = match ordering {
            CjkFontOrdering::AdobeJapan => "あ",
            CjkFontOrdering::AdobeKorea => "한",
            CjkFontOrdering::AdobeGb => "们",
            CjkFontOrdering::AdobeCns => "們",
        };
        let fonts = self.fonts.get_or_init(SystemFontProvider::new);
        let found = fonts.font_for(&FallbackRequest { cluster: letter, family: &FontFamily::Proportional });
        found.map(|f| f.data)
    }
}

impl FontLoader for ForPdf {
    fn load_cjk_font(&self, name: &str, ordering: CjkFontOrdering, _serif: bool) -> Option<Font> {
        let mut found = self.found.lock().ok()?;
        let data = match found.iter().find(|f| f.0 == ordering) {
            Some((_, data)) => data.clone(),
            None => {
                let data = self.find(ordering);
                found.push((ordering, data.clone()));
                data
            }
        }?;
        Font::from_bytes_with_index(name, data.index as i32, (*data.font).as_ref()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Color32, FontId, InsertFontFamily, FontPriority};

    /// Gives the font named `name` among egui's own for any letter.
    struct Gives(&'static str);

    impl FontProvider for Gives {
        fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
            let data = FontDefinitions::default().font_data[self.0].as_ref().clone();
            let family = InsertFontFamily { family: request.family.clone(), priority: FontPriority::Lowest };
            Some(FontInsert::new(self.0, data, vec![family]))
        }
    }

    #[test]
    fn fonts_found_stand_on_the_baseline_of_the_first() {
        // Ubuntu, first for proportional text, lacks box drawing, which
        // Hack has. Ubuntu's row is 0.015 em shorter and its ascent
        // 0.004 em taller, so centred on Ubuntu's row Hack would ride
        // 0.011 em, 11 pixels here, above Ubuntu's baseline.
        let ctx = eframe::egui::Context::default();
        ctx.add_font_provider(std::sync::Arc::new(Aligned::new(Gives("Hack"))));
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let glyphs = |text: &str, family| {
                let font = FontId::new(1000.0, family);
                ui.fonts_mut(|f| f.layout_no_wrap(text.into(), font, Color32::WHITE)).rows[0].row.glyphs.clone()
            };
            // How far above its baseline Hack draws it as the first font.
            let above = glyphs("─", FontFamily::Monospace)[0].uv_rect.offset.y;
            let [x, found] = &glyphs("x─", FontFamily::Proportional)[..] else { panic!("not two glyphs") };
            let baseline = found.pos.y + found.uv_rect.offset.y - above;
            assert!((baseline - x.pos.y).abs() <= 1.0, "{baseline} for {}", x.pos.y);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn a_font_found_for_two_families_is_moved_for_each() {
        let aligned = Aligned::new(Gives("Ubuntu-Light"));
        let [mono, prop] = [FontFamily::Monospace, FontFamily::Proportional]
            .map(|family| aligned.font_for(&FallbackRequest { cluster: "日", family: &family }).unwrap());
        assert_ne!(mono.data.tweak, prop.data.tweak);
        // egui keeps the first font given a name, however moved.
        assert_ne!(mono.name, prop.name);
    }
}
