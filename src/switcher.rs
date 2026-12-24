//! Shows the open windows as a deck of cards during a slide, and switches to the
//! chosen one.
// Remove this line when every part is in place.
#![allow(dead_code)]

mod demo;
mod loader;
mod overlay;
mod render;
mod scene;
mod title;
mod windows;

pub use demo::{ARGUMENT, run as run_demo};
pub use overlay::Switcher;

/// Pixels with the alpha multiplied in, 0xAARRGGBB, rows from top to bottom.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

/// A place on the overlay in physical pixels, from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Everything on the screen at one moment. The scene makes it and the renderer
/// draws it.
#[derive(Debug, Clone, Default)]
pub struct Frame {
    /// How dark the desktop behind the deck is, from 0 to 1.
    pub dim: f32,
    /// The floor. It lies behind the cards.
    pub dots: Vec<DotView>,
    /// From the back to the front.
    pub cards: Vec<CardView>,
    /// More than one while the title changes.
    pub titles: Vec<TitleView>,
}

/// One window of the deck.
#[derive(Debug, Clone, Copy)]
pub struct CardView {
    /// Which window it is.
    pub index: usize,
    /// The size of the card before `matrix`, in pixels.
    pub size: (f32, f32),
    /// Turns a point of the card into a place on the overlay. The point is the
    /// row `[x, y, 0, 1]`, in pixels from the middle of the card. The result is
    /// the row `[x * w, y * w, depth, w]`, in overlay pixels times `w`.
    pub matrix: [[f32; 4]; 4],
    /// The radius of the corners before `matrix`.
    pub radius: f32,
    /// From 0 to 1, for the card and its shadow.
    pub opacity: f32,
    /// How much darker the card is, from 0 to 1.
    pub shade: f32,
    /// The strength of the shadow, from 0 to 1. It is 0 at the real window.
    pub shadow: f32,
    /// The strength of the green outline of the chosen card, from 0 to 1.
    pub glow: f32,
    /// How much of the picture shows over the surface with the icon, from 0 to 1.
    pub picture: f32,
}

/// One dot of the floor, already in perspective.
#[derive(Debug, Clone, Copy)]
pub struct DotView {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    /// From 0, grey and flat, to 1, a green ball.
    pub lit: f32,
    pub opacity: f32,
}

/// The icon and the name of a window under the deck.
#[derive(Debug, Clone, Copy)]
pub struct TitleView {
    pub index: usize,
    /// The middle of the title on the overlay.
    pub x: f32,
    pub y: f32,
    pub opacity: f32,
}

/// Sends the slide to the thread of the overlay.
pub struct Switcher;

impl Switcher {
    /// Starts the thread. It makes nothing for the GPU yet.
    pub fn spawn() -> Self {
        Self
    }
    /// A finger landed where a slide could open the deck, so the GPU parts get ready.
    pub fn prepare(&self) {}
    pub fn begin(&self) {}
    /// Moves by a number of cards. Positive goes to the next window.
    pub fn add(&self, _cards: f32) {}
    /// The finger lifted, so the chosen window comes to the front.
    pub fn end(&self) {}
    pub fn cancel(&self) {}
}
