//! Fonts of the system for what the UI's own fonts lack, such as the
//! Chinese, Japanese and Korean of notes.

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

/// Fonts of the system, each moved down onto the baseline of the first
/// font of its family. egui centres a font for other letters on the row
/// the first font sets: one with a large line gap, as some for Chinese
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

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{FontTweak, InsertFontFamily, FontPriority};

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
        // Ubuntu has a taller row for its size than Hack.
        let aligned = Aligned::new(Gives("Ubuntu-Light"));
        let mut names = Vec::new();
        for family in [FontFamily::Monospace, FontFamily::Proportional] {
            let insert = aligned.font_for(&FallbackRequest { cluster: "日", family: &family }).unwrap();
            let (first, own) = (Metrics::first_of(&family).unwrap(), Metrics::of(&insert.data).unwrap());
            let FontTweak { y_offset_factor, .. } = insert.data.tweak;
            let baseline = own.ascent + 0.5 * (first.row_height - own.row_height) + y_offset_factor;
            assert!((baseline - first.ascent).abs() < 1e-6, "{family:?}: {baseline} for {}", first.ascent);
            names.push(insert.name);
        }
        // Moved by as much as each family needs.
        assert_ne!(names[0], names[1]);
    }
}
