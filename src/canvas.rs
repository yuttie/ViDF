//! The canvas: a space of its own beside the pages, without edges, where
//! parts of pages, text and drawings go anywhere, as on the pages of a
//! notebook. Other viewers never show it.
//!
//! A canvas unit is a point of a page clipped at its own size, and y
//! grows down, as on pages.

use crate::annot::{CHAR_WIDTH, LINE_HEIGHT};
use crate::geom::Vec2;

/// The size of text written on the canvas, in canvas units.
pub const TEXT_SIZE: f32 = 12.0;

/// A cell of the grid the cursor moves on: a letter of text wide and a
/// line high, from the origin.
pub const CELL: Vec2 = Vec2::new(CHAR_WIDTH * TEXT_SIZE, LINE_HEIGHT * TEXT_SIZE);
