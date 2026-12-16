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
            ("f t", "to, till a letter on the line; F T back"),
            ("; ,", "repeat f F t T, the other way"),
            ("{ }", "previous, next block of text"),
            ("gg G", "start, end of the PDF; with a count, page N"),
            ("J K", "next, previous page"),
            ("H M L", "top, middle, bottom of the screen"),
            ("s", "type letters, then the label shown to jump"),
            ("]a [a", "next, previous annotation"),
            ("click", "to the text there, in the window clicked"),
        ],
    },
    Section {
        title: "Windows",
        keys: &[
            (":sp :vs", "split, side by side; also ^W s ^W v"),
            ("^W h j k l", "the window left, below, above, right"),
            ("^W w W p", "next, previous window; the last one used"),
            (":clo :on", "close the window, all others; ^W c ^W o"),
        ],
    },
    Section {
        title: "Scrolling and zoom",
        keys: &[
            ("^D ^U", "half a screen down, up"),
            ("^F ^B", "a screen down, up; also PageDown, PageUp"),
            ("^E ^Y", "three lines down, up"),
            ("zz zt zb", "scroll the cursor to the middle, top, bottom"),
            ("zh zl", "scroll left, right; zH zL half a screen"),
            ("wheel", "scroll the window it is over; Ctrl zooms"),
            ("Shift wheel", "scroll it left, right"),
            ("touchpad", "two fingers scroll; Ctrl or a pinch zooms"),
            ("+ -", "zoom in, out"),
            ("zw zp", "fit the page's width, the page; zW zP all"),
        ],
    },
    Section {
        title: "Searching",
        keys: &[
            ("/ ?", "search forward, backward"),
            ("n N", "repeat the search, the other way"),
            ("^G ^T", "next, previous match while typing"),
            (":noh ^L", "hide the matches until the next search"),
        ],
    },
    Section {
        title: "Annotating",
        keys: &[
            ("v V", "select characters, lines"),
            ("drag", "select from the text clicked to the pointer"),
            ("i", "place a note and write it, or edit one here"),
            ("x dd", "delete the annotation at the cursor"),
            ("\"g cg", "green from now on, here; also y b r p o"),
            ("^Q", "clip an area of the page for the canvas"),
            ("u ^R", "undo, redo"),
            ("^G", "count pages and annotations"),
        ],
    },
    Section {
        title: "In a selection",
        keys: &[
            ("s Enter", "highlight it in the current color; ag green"),
            ("y", "copy its text to the clipboard"),
            ("x d", "delete what it touches; cg makes that green"),
            ("o", "go to its other end"),
            ("^Q", "clip what it covers for the canvas"),
            ("/ ?", "extend it to a match"),
            ("Esc", "cancel"),
        ],
    },
    Section {
        title: "Writing a note",
        keys: &[
            ("h j k l", "place it; H J K L 8 cells; 0 $ gg G edges"),
            ("v o", "mark an area for it, go to its other corner"),
            ("Enter Esc", "write there, or none; then new line, finish"),
            ("^W ^V", "delete a word, paste; ^V also in : and /"),
        ],
    },
    Section {
        title: "Canvas",
        keys: &[
            ("gc", "show the canvas here, or the pages; :canvas"),
            ("h j k l", "move the cursor; H J K L 8 cells"),
            ("i", "write text at the cursor, or edit it"),
            ("p", "put the area ^Q clipped at the cursor"),
            ("m x cg", "move, delete, recolor what is at the cursor"),
            ("+ - Enter", "size what m moves, drop it there"),
            ("zp zP", "fit what is at the cursor; all of the canvas"),
            ("mouse", "draw; right erases; middle pans"),
            ("Ctrl mouse", "move what it is on"),
        ],
    },
    Section {
        title: "Commands",
        keys: &[
            (":w", "write annotations and the canvas to the PDF"),
            (":q", "close the window or quit; :q! discards"),
            (":wq ZZ", "write if needed and :q; also :x"),
            ("ZQ", "as :q!; :qa quits all windows"),
            (":clear", "remove all; then :w restores the PDF"),
            (":color red", "choose a color by name"),
            (":zoom N", "zoom to N percent"),
            (":layout h", "side by side; also v, N columns, 1 2 | _ 4"),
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

/// The sections in order, in no more columns than fit in `width`
/// characters, with the tallest column as short as it can be.
pub fn columns(width: usize) -> Vec<Vec<Row>> {
    let n = ((width + GAP) / (column_width() + GAP)).clamp(1, SECTIONS.len());
    // Filling each column as far as a height allows takes the fewest
    // columns, so the first height that takes no more than n is the least.
    let height = (1..).find(|&h| starts(h).filter(|&s| s).count() <= n).unwrap();
    let mut out: Vec<Vec<Row>> = Vec::new();
    for (s, start) in SECTIONS.iter().zip(starts(height)) {
        if start {
            out.push(Vec::new());
        } else {
            out.last_mut().unwrap().push(Row::Blank);
        }
        let col = out.last_mut().unwrap();
        col.push(Row::Title(s.title));
        col.extend(s.keys.iter().map(|&(k, d)| Row::Keys(k, d)));
    }
    out
}

/// Whether each section starts a column, when the sections fill the
/// columns in order and a column ends before it grows taller than
/// `height` rows.
fn starts(height: usize) -> impl Iterator<Item = bool> {
    let mut rows = 0;
    SECTIONS.iter().map(move |s| {
        let section = s.keys.len() + 1;
        let start = rows == 0 || rows + 1 + section > height;
        rows = if start { section } else { rows + 1 + section };
        start
    })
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
    }

    /// The least height of the tallest column, over every way to cut
    /// the sections into at most `n` columns in order.
    fn least_height(n: usize) -> usize {
        let rows: Vec<usize> = SECTIONS.iter().map(|s| s.keys.len() + 1).collect();
        let tallest = |cuts: u32| {
            let (mut col, mut tallest) = (0, 0);
            for (i, r) in rows.iter().enumerate() {
                col = if i == 0 || (cuts >> (i - 1)) & 1 == 1 { *r } else { col + 1 + r };
                tallest = tallest.max(col);
            }
            tallest
        };
        (0..1 << (rows.len() - 1)).filter(|c: &u32| (c.count_ones() as usize) < n).map(tallest).min().unwrap()
    }

    #[test]
    fn columns_are_as_short_as_they_can_be() {
        for n in 1..=SECTIONS.len() {
            let cols = columns(n * column_width() + (n - 1) * GAP);
            assert!(cols.len() <= n);
            assert_eq!(cols.iter().map(Vec::len).max(), Some(least_height(n)), "{n} columns");
        }
    }

    #[test]
    fn text_is_ascii() {
        let text = SECTIONS.iter().flat_map(|s| s.keys.iter().flat_map(|k| [k.0, k.1]).chain([s.title]));
        for t in text.chain([TITLE, NOTE, HINT, HINT_SCROLL]) {
            assert!(t.is_ascii(), "{t:?}");
        }
    }
}
