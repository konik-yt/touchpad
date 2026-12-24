//! Draws the icon and the name of a window, which show under the deck.

use super::Picture;
use crate::canvas::{Align, Canvas, Rect, Style};
use crate::fonts::{self, BOLD};

/// Sizes in pixels at 100% scaling.
const HEIGHT: f32 = 40.0;
const ICON: f32 = 28.0;
const GAP: f32 = 12.0;
const TEXT: f32 = 20.0;
/// Room for the shadow and for letters that are wider than they claim.
const MARGIN: f32 = 4.0;
const COLOR: u32 = 0xFF_F3_F5_F6;
/// Keeps the text readable over a bright window.
const SHADOW: u32 = 0x90_00_00_00;

/// The title takes at most half of the screen, and a longer name ends in dots.
pub fn draw(name: &str, icon: Option<&Picture>, screen: u32, scale: f32) -> Picture {
    fonts::add();
    let style = Style {
        font: BOLD,
        size: TEXT * scale,
        align: Align::Left,
        wrap: false,
    };
    let left = MARGIN * scale + icon.map_or(0.0, |_| (ICON + GAP) * scale);
    let most = (screen as f32 / 2.0 - left).max(1.0);
    let measured = Canvas::new(1, 1).text_width(name, style);
    // A little more than measured, or GDI+ can cut the last letter.
    let width = (measured * 1.02 + scale).min(most);

    let size = |length: f32| length.ceil() as i32;
    let mut canvas = Canvas::new(size(left + width + MARGIN * scale), size(HEIGHT * scale));
    if let Some(icon) = icon {
        let place = Rect {
            x: MARGIN * scale,
            y: (HEIGHT - ICON) / 2.0 * scale,
            w: ICON * scale,
            h: ICON * scale,
        };
        canvas.image(&to_canvas(icon), place);
    }
    let place = Rect {
        x: left,
        y: 0.0,
        w: width,
        h: HEIGHT * scale,
    };
    let below = Rect {
        y: place.y + 1.5 * scale,
        ..place
    };
    canvas.text(name, style, below, SHADOW);
    canvas.text(name, style, place, COLOR);
    Picture {
        width: canvas.width as u32,
        height: canvas.height as u32,
        pixels: canvas.pixels().to_vec(),
    }
}

fn to_canvas(picture: &Picture) -> Canvas {
    let mut canvas = Canvas::new(picture.width as i32, picture.height as i32);
    if canvas.pixels().len() == picture.pixels.len() {
        canvas.pixels_mut().copy_from_slice(&picture.pixels);
    }
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_takes_at_most_half_of_the_screen() {
        let long = "A very long name of a document ".repeat(20);
        let title = draw(&long, None, 1000, 1.0);
        assert!((400..=510).contains(&title.width), "{}", title.width);
        assert_eq!(title.pixels.len() as u32, title.width * title.height);
        let short = draw("Notes", None, 1000, 1.0);
        assert!(short.width < 200, "{}", short.width);
    }

    #[test]
    fn the_icon_stands_before_the_name() {
        let icon = Picture {
            width: 32,
            height: 32,
            pixels: vec![0xFF_FF_00_00; 32 * 32],
        };
        let title = draw("Notes", Some(&icon), 1000, 1.0);
        let middle = (title.height / 2 * title.width) as usize;
        assert_eq!(title.pixels[middle + 18], 0xFF_FF_00_00);
        assert!(title.width > draw("Notes", None, 1000, 1.0).width);
    }
}
