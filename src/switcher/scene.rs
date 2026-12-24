//! The motion of the deck. This module makes no Windows calls.

use super::{Frame, Place};

/// What the scene knows about a window.
#[derive(Debug, Clone, Copy)]
pub struct Card {
    /// The real place of the window on the overlay. `None` if it is minimized
    /// or on another monitor.
    pub place: Option<Place>,
    /// Width divided by height, for the shape of the card.
    pub aspect: f32,
}

pub struct Scene;

impl Scene {
    /// `size` is the overlay in physical pixels, and `scale` is 1 at 96 DPI. The
    /// first card is the window in front if `from_front` is true. If `animate` is
    /// false, everything jumps to where it would end.
    pub fn new(
        _size: (f32, f32),
        _scale: f32,
        _cards: Vec<Card>,
        _from_front: bool,
        _animate: bool,
    ) -> Self {
        Self
    }

    /// Moves the deck by a number of cards. Positive goes to the next window.
    pub fn drag(&mut self, _cards: f32) {}

    /// The picture of a window is ready and fades in.
    pub fn picture_arrived(&mut self, _index: usize) {}

    /// The chosen window.
    pub fn chosen(&self) -> usize {
        0
    }

    /// The finger lifted. The chosen card grows into its window.
    pub fn switch(&mut self) {}

    /// The slide was cancelled. The first card goes back to its place.
    pub fn cancel(&mut self) {}

    /// Moves time forward.
    pub fn step(&mut self, _seconds: f32) {}

    /// Whether the next frame differs from this one without new input.
    pub fn is_moving(&self) -> bool {
        false
    }

    /// Whether the overlay can go away, after `switch` or `cancel`.
    pub fn is_done(&self) -> bool {
        true
    }

    pub fn frame(&self) -> Frame {
        Frame::default()
    }
}
