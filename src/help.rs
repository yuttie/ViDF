//! The overview of keys that `:help` shows.
//!
//! All text is ASCII, so that widths in a monospace font are character
//! counts.

pub struct Section {
    pub title: &'static str,
    /// Keys, and what they do.
    pub keys: &'static [(&'static str, &'static str)],
}

pub const TITLE: &str = "ViDF keys";
pub const NOTE: &str = "Most motions take a count, as in 3w, 5j or 2]a.";
pub const HINT: &str = "q closes";
/// The hint when the overview does not fit on screen.
pub const HINT_SCROLL: &str = "j k scroll   q closes";

pub const SECTIONS: &[Section] = &[
    Section {
        title: "Moving",
        keys: &[
            ("h j k l", "left, down, up, right; also arrow keys"),
            ("w b e", "next word, word start, word end"),
            ("0 $", "start, end of the line"),
            ("{ }", "previous, next block of text"),
            ("gg G", "start, end of the PDF; with a count, page N"),
            ("J K", "next, previous page"),
            ("H M L", "top, middle, bottom of the screen"),
            ("]a [a", "next, previous annotation"),
        ],
    },
    Section {
        title: "Scrolling and zoom",
        keys: &[
            ("^D ^U", "half a screen down, up"),
            ("^F ^B", "a screen down, up; also PageDown, PageUp"),
            ("^E ^Y", "three lines down, up"),
            ("zz zt zb", "scroll the cursor to the middle, top, bottom"),
            ("+ -", "zoom in, out"),
            ("zw zp", "fit the width, the page"),
        ],
    },
    Section {
        title: "Searching",
        keys: &[("/ ?", "search forward, backward"), ("n N", "repeat the search, the other way")],
    },
    Section {
        title: "Annotating",
        keys: &[
            ("v V", "select characters, lines"),
            ("i", "write a note, or edit the one at the cursor"),
            ("x dd", "delete the annotation at the cursor"),
            ("\"g", "green from now on; also y b r p o"),
            ("u ^R", "undo, redo"),
            ("^G", "count pages and annotations"),
        ],
    },
    Section {
        title: "In a selection",
        keys: &[
            ("a", "highlight it; also s, Enter"),
            ("y", "copy its text to the clipboard"),
            ("x d", "delete the annotations it touches"),
            ("o", "go to its other end"),
            ("Esc", "cancel"),
        ],
    },
    Section {
        title: "In a note",
        keys: &[("Enter", "new line"), ("^W", "delete the word before"), ("Esc", "finish; also ^C")],
    },
    Section {
        title: "Commands",
        keys: &[
            (":w", "write the annotations into the PDF"),
            (":q", "quit; :q! discards unsaved annotations"),
            (":wq ZZ", "write if needed and quit; also :x"),
            ("ZQ", "quit without writing"),
            (":clear", "remove all; then :w restores the PDF"),
            (":color red", "choose a color by name"),
            (":zoom N", "zoom to N percent"),
            (":N", "go to page N"),
            (":help", "show this; also :h"),
        ],
    },
];

/// Characters between the columns.
pub const GAP: usize = 4;

/// Width of the key column, in characters.
pub fn key_width() -> usize {
    SECTIONS.iter().flat_map(|s| s.keys).map(|k| k.0.len()).max().unwrap_or(0) + 2
}

/// Width of a column, in characters.
pub fn column_width() -> usize {
    let text = SECTIONS.iter().flat_map(|s| s.keys).map(|k| k.1.len()).max().unwrap_or(0);
    let titles = SECTIONS.iter().map(|s| s.title.len()).max().unwrap_or(0);
    (key_width() + text).max(titles)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Row {
    Title(&'static str),
    Keys(&'static str, &'static str),
    Blank,
}

/// The sections in as many columns as fit in `width` characters, in
/// order, with the columns about equally tall.
pub fn columns(width: usize) -> Vec<Vec<Row>> {
    let n = ((width + GAP) / (column_width() + GAP)).clamp(1, SECTIONS.len());
    let rows = |s: &Section| s.keys.len() + 1;
    let total = SECTIONS.iter().map(rows).sum::<usize>() + SECTIONS.len() - 1;
    let target = total.div_ceil(n);
    let mut out = vec![Vec::new()];
    for s in SECTIONS {
        let col = out.last().unwrap();
        if !col.is_empty() && col.len() + 1 + rows(s) > target && out.len() < n {
            out.push(Vec::new());
        }
        let col = out.last_mut().unwrap();
        if !col.is_empty() {
            col.push(Row::Blank);
        }
        col.push(Row::Title(s.title));
        col.extend(s.keys.iter().map(|&(k, d)| Row::Keys(k, d)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(cols: &[Vec<Row>]) -> Vec<Row> {
        cols.iter().flatten().copied().filter(|r| matches!(r, Row::Keys(..))).collect()
    }

    #[test]
    fn columns_fit_and_keep_everything_in_order() {
        let all = entries(&columns(0));
        assert_eq!(all.len(), SECTIONS.iter().map(|s| s.keys.len()).sum::<usize>());
        for width in [0, 80, 120, 200, 1000] {
            let cols = columns(width);
            let n = cols.len();
            assert!(n == 1 || n * column_width() + (n - 1) * GAP <= width, "{width}: {n} columns");
            assert_eq!(entries(&cols), all);
        }
        assert_eq!(columns(2 * column_width() + GAP).len(), 2);
        // Two columns are about equally tall.
        let cols = columns(2 * column_width() + GAP);
        assert!(cols[0].len().abs_diff(cols[1].len()) <= 10);
    }

    #[test]
    fn text_is_ascii() {
        let text = SECTIONS.iter().flat_map(|s| s.keys.iter().flat_map(|k| [k.0, k.1]).chain([s.title]));
        for t in text.chain([TITLE, NOTE, HINT, HINT_SCROLL]) {
            assert!(t.is_ascii(), "{t:?}");
        }
    }
}
