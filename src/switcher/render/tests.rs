use super::*;
use crate::switcher::scene::{Card, Scene};
use crate::switcher::{DotView, TitleView};

const RED: u32 = 0xFF_C8_14_28;
const SIZE: (u32, u32) = (200, 120);

fn picture(width: u32, height: u32, color: impl Fn(u32) -> u32) -> Picture {
    Picture {
        width,
        height,
        pixels: (0..width * height).map(color).collect(),
    }
}

fn flat(width: u32, height: u32, color: u32) -> Picture {
    picture(width, height, |_| color)
}

/// Every pixel has another colour, so a shift or a blur shows.
fn noise(width: u32, height: u32) -> Picture {
    picture(width, height, |i| {
        0xFF00_0000 | (i.wrapping_mul(2_654_435_761) >> 8)
    })
}

/// A renderer with one window, which has a red picture.
fn red() -> Renderer {
    let mut renderer = Renderer::new(None, SIZE).unwrap();
    renderer.clear(1);
    renderer.set_picture(0, &flat(80, 60, RED)).unwrap();
    renderer
}

/// An 80 by 60 card with its top left corner at (60, 30), as a real window
/// looks: no shadow, glow or shade. `change` makes it differ from that.
fn card(change: impl Fn(&mut CardView)) -> Frame {
    let mut card = CardView {
        index: 0,
        size: (80.0, 60.0),
        matrix: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [100.0, 60.0, 0.0, 1.0],
        ],
        radius: 0.0,
        opacity: 1.0,
        shade: 0.0,
        shadow: 0.0,
        glow: 0.0,
        picture: 1.0,
    };
    change(&mut card);
    Frame {
        cards: vec![card],
        ..Default::default()
    }
}

fn draw(renderer: &mut Renderer, frame: &Frame) -> Picture {
    renderer.draw(frame, 1.0).unwrap();
    renderer.read().unwrap()
}

impl Picture {
    fn at(&self, x: u32, y: u32) -> u32 {
        self.pixels[(y * self.width + x) as usize]
    }
}

fn channels(color: u32) -> [i32; 4] {
    color.to_be_bytes().map(i32::from)
}

#[track_caller]
fn assert_close(color: u32, expected: u32, tolerance: i32) {
    let far = channels(color)
        .into_iter()
        .zip(channels(expected))
        .any(|(a, b)| (a - b).abs() > tolerance);
    assert!(!far, "{color:08X} is not close to {expected:08X}");
}

/// The deck starts and ends on the real window, so a difference would flicker.
#[test]
fn a_card_at_its_window_is_an_exact_copy() {
    let mut renderer = Renderer::new(None, SIZE).unwrap();
    let picture = noise(80, 60);
    renderer.clear(1);
    renderer.set_picture(0, &picture).unwrap();
    let result = draw(&mut renderer, &card(|_| ()));
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            let inside = (60..140).contains(&x) && (30..90).contains(&y);
            let expected = if inside {
                picture.at(x - 60, y - 30)
            } else {
                0
            };
            assert_close(result.at(x, y), expected, 1);
        }
    }
}

#[test]
fn corners_opacity_and_shade_change_a_card() {
    let mut renderer = red();
    let round = card(|c| c.radius = 12.0);
    let result = draw(&mut renderer, &round);
    for (x, y) in [(60, 30), (139, 30), (60, 89), (139, 89)] {
        assert_eq!(result.at(x, y), 0);
    }
    assert_close(result.at(100, 30), RED, 1);
    let partly = |p: &&u32| (1..255).contains(&(**p >> 24));
    assert!(result.pixels.iter().filter(partly).count() > 20);

    let mut middle = |frame| draw(&mut renderer, &frame).at(100, 60);
    let half = card(|c| c.opacity = 0.5);
    assert_close(middle(half), 0x80_64_0A_14, 1);
    let dark = card(|c| c.shade = 0.5);
    assert_close(middle(dark), 0xFF_67_10_19, 1);
}

#[test]
fn a_card_without_a_picture_shows_the_icon_on_the_surface() {
    let mut renderer = Renderer::new(None, SIZE).unwrap();
    renderer.clear(2);
    renderer.set_icon(0, &flat(16, 16, 0xFF_00_00_FF)).unwrap();
    let result = draw(&mut renderer, &card(|_| ()));
    assert_close(result.at(100, 60), 0xFF_00_00_FF, 1);
    assert_close(result.at(100, 31), 0xFF_3D_42_48, 2);
    assert_close(result.at(100, 88), 0xFF_2F_33_38, 2);

    // The picture fades in over it.
    renderer.set_picture(0, &flat(80, 60, RED)).unwrap();
    let half = card(|c| c.picture = 0.5);
    let result = draw(&mut renderer, &half);
    assert_close(result.at(100, 60), 0xFF_64_0A_94, 1);
    // The other window has neither.
    let other = card(|c| c.index = 1);
    let result = draw(&mut renderer, &other);
    assert_close(result.at(100, 60), 0xFF_36_3B_40, 2);
}

#[test]
fn the_shadow_and_the_glow_lie_around_the_card() {
    let mut renderer = red();
    let shadow = card(|c| c.shadow = 1.0);
    let result = draw(&mut renderer, &shadow);
    let below = result.at(100, 95);
    assert_eq!(below & 0xFF_FF_FF, 0);
    assert!(below >> 24 > result.at(100, 24) >> 24);
    assert_close(result.at(100, 60), RED, 1);

    let glow = card(|c| c.glow = 1.0);
    let result = draw(&mut renderer, &glow);
    assert_close(result.at(100, 91), 0xFF_34_E0_80, 1);
    let halo = channels(result.at(100, 100));
    assert!(halo[0] > 20 && halo[2] > halo[1] && halo[2] > halo[3]);
    assert_close(result.at(100, 60), RED, 1);
}

/// The screen adds these colours to the desktop, so a channel above the alpha
/// would make it too bright.
#[test]
fn no_channel_is_larger_than_the_alpha() {
    let mut renderer = Renderer::new(None, (640, 400)).unwrap();
    renderer.clear(5);
    renderer.set_picture(0, &noise(320, 200)).unwrap();
    renderer.set_icon(1, &noise(48, 48)).unwrap();
    renderer.set_title(0, &noise(100, 20)).unwrap();
    let window = Card {
        place: None,
        aspect: 1.6,
    };
    let mut scene = Scene::new((640.0, 400.0), 1.0, vec![window; 5], false, true);
    scene.picture_arrived(0);
    // In the middle of a slide, with turned cards and a ripple.
    for _ in 0..40 {
        scene.drag(0.015);
        scene.step(0.01);
    }
    let picture = draw(&mut renderer, &scene.frame());
    for &pixel in &picture.pixels {
        let [alpha, colors @ ..] = channels(pixel);
        assert!(colors.into_iter().all(|c| c <= alpha), "{pixel:08X}");
    }
}

#[test]
fn dots_and_titles_are_drawn_at_their_place() {
    let mut renderer = Renderer::new(None, SIZE).unwrap();
    renderer.clear(1);
    renderer.set_title(0, &flat(20, 10, RED)).unwrap();
    let dot = |x, lit| DotView {
        x,
        y: 20.5,
        radius: 5.0,
        lit,
        opacity: 1.0,
    };
    let title = TitleView {
        index: 0,
        x: 100.0,
        y: 100.0,
        opacity: 0.5,
    };
    // More dots than the first buffer has room for.
    let mut dots = vec![dot(-50.0, 0.0); 2500];
    dots.extend([dot(20.5, 0.0), dot(60.5, 1.0)]);
    let whole = Frame {
        dots,
        titles: vec![title, TitleView { index: 7, ..title }],
        ..Default::default()
    };
    let result = draw(&mut renderer, &whole);
    assert_eq!(result.at(20, 20), 0xFF_70_78_80);
    assert_eq!(result.at(20, 27), 0);
    let [alpha, red, green, _] = channels(result.at(60, 20));
    assert!(alpha == 255 && green > red + 40);
    assert_close(result.at(90, 95), 0x80_64_0A_14, 1);
    assert_close(result.at(109, 104), 0x80_64_0A_14, 1);
    assert_eq!(result.at(89, 95), 0);
    assert_eq!(result.at(110, 104), 0);
}

#[test]
fn bad_input_is_ignored() {
    let mut renderer = red();
    let good = flat(80, 60, RED);
    let short = Picture {
        width: 80,
        height: 61,
        pixels: vec![0; 80 * 60],
    };
    for bad in [&flat(0, 0, 0), &flat(0, 9, 0), &flat(9, 0, 0), &short] {
        renderer.set_picture(0, bad).unwrap();
        renderer.set_icon(0, bad).unwrap();
        renderer.set_title(0, bad).unwrap();
    }
    renderer.set_picture(1, &good).unwrap();
    renderer.set_icon(usize::MAX, &good).unwrap();
    renderer.set_title(9, &good).unwrap();
    let result = draw(&mut renderer, &card(|_| ()));
    assert_close(result.at(100, 60), RED, 1);
}

#[test]
fn a_new_size_and_cleared_windows_work() {
    let mut renderer = red();
    renderer.resize((150, 100)).unwrap();
    let result = draw(&mut renderer, &card(|_| ()));
    assert_eq!((result.width, result.height), (150, 100));
    assert_close(result.at(100, 60), RED, 1);

    renderer.clear(1);
    let result = draw(&mut renderer, &card(|_| ()));
    assert_close(result.at(100, 60), 0xFF_36_3B_40, 2);

    // Nothing of the last frame stays.
    let empty = draw(&mut renderer, &Frame::default());
    assert!(empty.pixels.iter().all(|&p| p == 0));
}

#[test]
fn an_icon_fits_the_card() {
    assert_eq!(icon_size((48.0, 48.0), (400.0, 192.0)), (48.0, 48.0));
    assert_eq!(icon_size((48.0, 24.0), (4000.0, 3000.0)), (96.0, 48.0));
    assert_eq!(icon_size((100.0, 100.0), (400.0, 50.0)).0.round(), 30.0);
}
