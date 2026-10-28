//! Annotations made in ViDF, independent of how they are stored in the PDF.

use unicode_segmentation::UnicodeSegmentation;

use crate::geom::{Rect, Vec2};

use crate::text::Quad;

#[derive(Clone, Debug, PartialEq)]
pub enum AnnotKind {
    Highlight { quads: Vec<Quad> },
    /// Free text in a box `width` wide whose top-left corner is at `at`,
    /// wrapped to fit, with a line to `anchor`, the point in the text it
    /// is about, if it has one.
    Note { at: Vec2, width: f32, text: String, size: f32, anchor: Option<Vec2> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Annot {
    pub page: usize,
    pub color: [f32; 3],
    pub kind: AnnotKind,
}

/// Width of a glyph in the UI's monospace font, relative to the font size.
pub const CHAR_WIDTH: f32 = 0.6;
pub const LINE_HEIGHT: f32 = 1.25;
pub const NOTE_PADDING: f32 = 2.0;
pub const NOTE_SIZE: f32 = 9.0;

/// Advance widths of Helvetica, the font of notes in the PDF, from the
/// space to `~`, in thousandths of the font size.
#[rustfmt::skip]
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// Whether `c` is Chinese, Japanese or Korean. The blocks are wider than
/// those scripts, but Helvetica lacks every letter in them.
pub fn cjk(c: char) -> bool {
    matches!(c as u32,
        0x2EA..=0x2EB // Bopomofo tone marks
        | 0x1100..=0x11FF // Hangul Jamo
        | 0x2E80..=0xA4CF // CJK radicals to Yi
        | 0xA960..=0xA97F // Hangul Jamo Extended-A
        | 0xAC00..=0xD7FF // Hangul syllables, Hangul Jamo Extended-B
        | 0xF900..=0xFAFF // CJK compatibility ideographs
        | 0xFF00..=0xFFEF // halfwidth and fullwidth forms
        | 0x16FE0..=0x16FFF // ideographic symbols
        | 0x1AFF0..=0x1B2FF // kana supplements and Nushu
        | 0x1F200..=0x1F2FF // enclosed ideographs
        | 0x20000..=0x3FFFF // the ideographic planes
    )
}

/// Width of a line of note text relative to the font size: in the UI or
/// in the PDF, whichever is wider. Other characters count as 1, as wide as
/// the widest ones Helvetica has.
fn line_width(line: &str) -> f32 {
    let helvetica = |c: char| HELVETICA.get((c as usize).wrapping_sub(32)).map_or(1.0, |&w| f32::from(w) / 1000.0);
    let pdf: f32 = line.chars().map(helvetica).sum();
    pdf.max(ui_width(line))
}

/// Width of a line of note text in the UI, relative to the font size.
/// Letters its monospace font lacks come from other fonts: Chinese,
/// Japanese and Korean, and with them ① or ※, from fonts that draw them
/// as wide as the size, and emoji wider.
pub fn ui_width(line: &str) -> f32 {
    let width = |c| match c {
        _ if crate::fonts::monospace_has(c) => CHAR_WIDTH,
        _ if emoji(c) => EMOJI_WIDTH,
        _ => 1.0,
    };
    line.chars().map(width).sum()
}

/// Width of an emoji relative to the font size, as Noto Color Emoji, the
/// emoji of most Linux systems, draws them: 2550 of its 2048 units.
const EMOJI_WIDTH: f32 = 1.25;

/// Whether `c` is in the blocks of emoji.
fn emoji(c: char) -> bool {
    matches!(c as u32, 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x1F000..=0x1FAFF)
}

/// Width of a note that holds `text` with no line wrapped.
#[cfg(test)]
pub fn natural_width(text: &str, size: f32) -> f32 {
    text.lines().map(line_width).fold(CHAR_WIDTH, f32::max) * size + 2.0 * NOTE_PADDING
}

/// The lines of `text` in a note `width` wide: broken at spaces, or in a
/// word too long for a line, as Chinese and Japanese are written without
/// spaces. A line holds a letter at least, however narrow the note.
pub fn wrap(text: &str, width: f32, size: f32) -> Vec<String> {
    // Leeway for widths read back from a PDF, written to a few digits.
    let room = (width - 2.0 * NOTE_PADDING + 0.01) / size;
    let fits = |s: &str| line_width(s) <= room;
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for (i, word) in para.split(' ').enumerate() {
            let joined = if i == 0 { word.to_owned() } else { format!("{line} {word}") };
            if i == 0 || fits(&joined) {
                line = joined;
                if fits(&line) {
                    continue;
                }
            } else {
                out.push(std::mem::replace(&mut line, word.to_owned()));
                if fits(&line) {
                    continue;
                }
            }
            // Too long for a line of its own: as many letters as fit, each
            // as drawn, which may take more than one char, up to where a
            // line may break, if it may within them.
            let mut rest = std::mem::take(&mut line);
            while !fits(&rest) && rest.graphemes(true).nth(1).is_some() {
                let cuts: Vec<usize> = rest.grapheme_indices(true).skip(1).map(|(i, _)| i).take_while(|&i| fits(&rest[..i])).collect();
                let cut = cuts.iter().rev().find(|&&i| may_break(&rest[..i], &rest[i..])).or(cuts.last()).copied();
                let cut = cut.unwrap_or_else(|| rest.graphemes(true).next().map_or(0, str::len));
                let tail = rest.split_off(cut);
                out.push(std::mem::replace(&mut rest, tail));
            }
            line = rest;
        }
        out.push(line);
    }
    out
}

/// Marks that a line may not start with, as they close or end what is
/// before them: those of Unicode's line breaking classes CL, CP, EX, IS
/// and NS that Chinese and Japanese use, and the quotes that close in
/// them.
const CLOSING: &str = "!),.:;?]}’”‼‽⁆⁇⁈⁉、。々〉》」』】〕〗〙〛〜〞〟〻〼゛゜ゝゞ゠・ヽヾ\
    ︐︑︒︓︔︕︖︘︶︸︺︼︾﹀﹂﹄﹈﹐﹒﹔﹕﹖﹗﹚﹜﹞！），．：；？］｝｠｡｣､･ﾞﾟ";

/// Marks that a line may not end with, as they open what follows them:
/// class OP, and the quotes that open in Chinese and Japanese.
const OPENING: &str = "([{‘‚“„⁅〈《「『【〔〖〘〚〝︗︵︷︹︻︽︿﹁﹃﹇﹙﹛﹝（［｛｟｢";

/// Whether a line may break between `before` and `after` within a word:
/// beside a letter of Chinese, Japanese or Korean, which are written
/// without spaces, but neither before a mark that closes nor after one
/// that opens.
fn may_break(before: &str, after: &str) -> bool {
    let (Some(a), Some(b)) = (before.chars().next_back(), after.chars().next()) else { return false };
    (cjk(a) || cjk(b)) && !CLOSING.contains(b) && !OPENING.contains(a)
}

pub fn note_rect(at: Vec2, width: f32, text: &str, size: f32) -> Rect {
    let rows = wrap(text, width, size).len();
    let h = rows as f32 * size * LINE_HEIGHT + 2.0 * NOTE_PADDING;
    Rect::from_corners(at, at + Vec2::new(width, h))
}

/// The point on the edge of a note's `rect` nearest to its anchor, where
/// the line from the anchor ends.
pub fn leader_end(rect: Rect, anchor: Vec2) -> Vec2 {
    anchor.clamp(rect.min, rect.max)
}

pub struct Swatch {
    pub name: &'static str,
    pub key: char,
    /// Used for highlights, multiplied with the page, so text stays dark.
    pub highlight: [f32; 3],
    /// Used for note text, dark enough to read on paper.
    pub ink: [f32; 3],
}

pub const PALETTE: &[Swatch] = &[
    Swatch { name: "yellow", key: 'y', highlight: [1.0, 0.89, 0.2], ink: [0.6, 0.45, 0.0] },
    Swatch { name: "green", key: 'g', highlight: [0.55, 0.9, 0.45], ink: [0.1, 0.5, 0.1] },
    Swatch { name: "blue", key: 'b', highlight: [0.5, 0.75, 1.0], ink: [0.1, 0.3, 0.8] },
    Swatch { name: "red", key: 'r', highlight: [1.0, 0.55, 0.55], ink: [0.8, 0.1, 0.1] },
    Swatch { name: "purple", key: 'p', highlight: [0.8, 0.6, 1.0], ink: [0.5, 0.15, 0.7] },
    Swatch { name: "orange", key: 'o', highlight: [1.0, 0.7, 0.35], ink: [0.85, 0.4, 0.0] },
];

pub fn swatch_by_key(key: char) -> Option<usize> {
    PALETTE.iter().position(|s| s.key == key)
}

pub fn swatch_by_name(name: &str) -> Option<usize> {
    PALETTE.iter().position(|s| s.name.starts_with(name) && !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_rect_grows_with_text() {
        let a = note_rect(Vec2::ZERO, natural_width("ab", 10.0), "ab", 10.0);
        let b = note_rect(Vec2::ZERO, natural_width("abcd\nx", 10.0), "abcd\nx", 10.0);
        assert!(b.width() > a.width());
        assert!(b.height() > a.height());
        assert_eq!(a.min, Vec2::ZERO);
        // Down only, in a note of a set width.
        let c = note_rect(Vec2::ZERO, a.width(), "ab ab ab", 10.0);
        assert_eq!(c.width(), a.width());
        assert!(c.height() > b.height());
    }

    #[test]
    fn notes_wrap_to_their_width() {
        // Six letters wide, as letters count at most 0.6 of the size.
        let width = 6.0 * 0.6 * 10.0 + 2.0 * NOTE_PADDING;
        let lines = |text| wrap(text, width, 10.0);
        assert_eq!(lines("ab cd ef gh"), ["ab cd", "ef gh"]);
        assert_eq!(lines("ab\n\ncd"), ["ab", "", "cd"]);
        assert_eq!(lines("ab "), ["ab "]);
        assert_eq!(lines("abcdefghij kl"), ["abcdef", "ghij", "kl"]);
        // Letters as wide as the size, three of them in six.
        assert_eq!(lines("日本語の文章"), ["日本語", "の文章"]);
        // A letter a line, where none fits.
        assert_eq!(wrap("ab", 1.0, 10.0), ["a", "b"]);
        // Text that holds on its lines keeps them.
        let text = "WWW MMM\nsecond line";
        assert_eq!(wrap(text, natural_width(text, 9.0), 9.0), ["WWW MMM", "second line"]);
    }

    #[test]
    fn notes_fit_wide_letters_among_narrow() {
        // In the UI, 12 letters as wide as 0.6 of the size and 4 as wide
        // as the size; in the PDF, narrower.
        let text = "see 日本 and 한국 ok";
        let w = natural_width(text, 10.0);
        assert!((w - ((12.0 * CHAR_WIDTH + 4.0) * 10.0 + 2.0 * NOTE_PADDING)).abs() < 1e-3, "{w}");
        assert_eq!(wrap(text, w, 10.0), [text]);
    }

    #[test]
    fn notes_fit_symbols_from_other_fonts() {
        // The UI draws é and → from its monospace font, but ① and ※,
        // which it lacks, from a font for Chinese or Japanese, as wide as
        // the size.
        assert_eq!(ui_width("é→"), 2.0 * CHAR_WIDTH);
        assert_eq!(ui_width("①※"), 2.0);
        let text = "see ① and ※ ok";
        let w = natural_width(text, 10.0);
        assert!((w - ((12.0 * CHAR_WIDTH + 2.0) * 10.0 + 2.0 * NOTE_PADDING)).abs() < 1e-3, "{w}");
        assert_eq!(wrap(text, w, 10.0), [text]);
    }

    #[test]
    fn notes_fit_emoji() {
        // As wide as Noto Color Emoji, the emoji of most Linux systems,
        // draws them: 2550 of its 2048 units, wider than the size.
        assert!(ui_width("👍😀🚀") >= 3.0 * 2550.0 / 2048.0, "{}", ui_width("👍😀🚀"));
        // So a note that three letters as wide as the size would fill
        // holds two of them.
        assert_eq!(wrap("👍😀🚀", 3.0 * 10.0 + 2.0 * NOTE_PADDING, 10.0), ["👍😀", "🚀"]);
        // But as wide as the rest of Hack where it has them, as ♪.
        assert_eq!(ui_width("♪"), CHAR_WIDTH);
    }

    #[test]
    fn words_break_between_letters_drawn_as_one() {
        // A thumb and its skin tone, a flag, and か with the mark that
        // voices it, as text from macOS may have it: each drawn as one.
        let lines = |text, letters: f32| wrap(text, letters * 10.0 + 2.0 * NOTE_PADDING, 10.0);
        assert_eq!(lines("👍🏽👍🏽", 3.75), ["👍🏽", "👍🏽"]);
        assert_eq!(lines("🇯🇵🇰🇷", 3.75), ["🇯🇵", "🇰🇷"]);
        assert_eq!(lines("か\u{3099}か\u{3099}", 3.0), ["か\u{3099}", "か\u{3099}"]);
        // However narrow the note.
        assert_eq!(lines("👍🏽", 1.0), ["👍🏽"]);
    }

    #[test]
    fn chinese_and_japanese_break_where_a_line_may() {
        let lines = |text, letters: f32| wrap(text, letters * 10.0 + 2.0 * NOTE_PADDING, 10.0);
        // Not before a mark that closes, which takes the letter before it
        // down with it, nor after one that opens.
        assert_eq!(lines("これはテストです。次へ", 8.0), ["これはテストで", "す。次へ"]);
        assert_eq!(lines("彼は「はい」と言った", 3.0), ["彼は", "「は", "い」と", "言った"]);
        assert_eq!(lines("見た！次", 2.0), ["見", "た！", "次"]);
        // Nor within a word of letters of other scripts among them.
        assert_eq!(lines("日本語のPDFビューア", 5.5), ["日本語の", "PDFビュー", "ア"]);
        // Where it must, it does.
        assert_eq!(lines("。。。。", 2.0), ["。。", "。。"]);
        assert_eq!(lines("abcdefghij", 3.6), ["abcdef", "ghij"]);
    }

    #[test]
    fn helvetica_widths_match_mupdf() {
        let font = mupdf::Font::new("Helvetica").unwrap();
        for (c, &w) in (' '..='~').zip(&HELVETICA) {
            let advance = font.advance_glyph(font.encode_character(c as i32).unwrap()).unwrap();
            assert!((advance - f32::from(w) / 1000.0).abs() < 0.002, "{c:?}: {advance}");
        }
    }

    #[test]
    fn swatch_lookup() {
        assert_eq!(swatch_by_key('g'), Some(1));
        assert_eq!(swatch_by_name("pur"), Some(4));
        assert_eq!(swatch_by_name(""), None);
    }
}
