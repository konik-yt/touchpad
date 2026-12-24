//! Shows the open windows as a deck of cards during a slide, and switches to the
//! chosen one.

// The deck will use this module.
#![allow(dead_code)]

mod windows;

/// Pixels with the alpha multiplied in, 0xAARRGGBB, rows from top to bottom.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}
