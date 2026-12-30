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

fn set_picture(renderer: &mut Renderer, index: usize, picture: &Picture) {
    let size = (picture.width, picture.height);
    if let Some(texture) = Texture::new(size, &picture.pixels, 0) {
        renderer.set_picture(index, texture);
    }
}

/// A renderer with one window, which has a red picture.
fn red() -> Renderer {
    let mut renderer = Renderer::new(None, SIZE).unwrap();
    renderer.make_room(1);
    set_picture(&mut renderer, 0, &flat(80, 60, RED));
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
    renderer.make_room(1);
    set_picture(&mut renderer, 0, &picture);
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
    renderer.make_room(2);
    renderer.set_icon(0, flat(16, 16, 0xFF_00_00_FF));
    let result = draw(&mut renderer, &card(|_| ()));
    assert_close(result.at(100, 60), 0xFF_00_00_FF, 1);
    assert_close(result.at(100, 31), 0xFF_3D_42_48, 2);
    assert_close(result.at(100, 88), 0xFF_2F_33_38, 2);

    // The picture fades in over it.
    set_picture(&mut renderer, 0, &flat(80, 60, RED));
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
    renderer.make_room(5);
    set_picture(&mut renderer, 0, &noise(320, 200));
    renderer.set_icon(1, noise(48, 48));
    renderer.set_title(0, noise(100, 20));
    let window = Card {
        place: None,
        aspect: 1.6,
    };
    let mut scene = Scene::new((640.0, 400.0), 1.0, vec![window; 5], false, true);
    scene.picture_arrived(0);
    // In the middle of a slide, with turned cards and a ripple.
    for _ in 0..40 {
        scene.drag(0.02);
        scene.step(0.01);
    }
    assert_eq!(scene.chosen(), 1);
    let picture = draw(&mut renderer, &scene.frame());
    for &pixel in &picture.pixels {
        let [alpha, colors @ ..] = channels(pixel);
        assert!(colors.into_iter().all(|c| c <= alpha), "{pixel:08X}");
    }
}

#[test]
fn dots_and_titles_are_drawn_at_their_place() {
    let mut renderer = Renderer::new(None, SIZE).unwrap();
    renderer.make_room(1);
    renderer.set_title(0, flat(20, 10, RED));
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
    let whole = Frame {
        dots: vec![dot(20.5, 0.0), dot(60.5, 1.0)],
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
        set_picture(&mut renderer, 0, bad);
        renderer.set_icon(0, bad.clone());
        renderer.set_title(0, bad.clone());
    }
    set_picture(&mut renderer, 1, &good);
    renderer.set_icon(usize::MAX, good.clone());
    renderer.set_title(9, good.clone());
    let result = draw(&mut renderer, &card(|_| ()));
    assert_close(result.at(100, 60), RED, 1);
}

#[test]
fn nothing_of_the_last_frame_stays() {
    let mut renderer = red();
    draw(&mut renderer, &card(|_| ()));
    let empty = draw(&mut renderer, &Frame::default());
    assert!(empty.pixels.iter().all(|&p| p == 0));
}

/// A frame with nothing but the desktop, `share` of the way to the open deck.
fn desktop(share: f32) -> Frame {
    Frame {
        dim: DIM * share,
        ..Default::default()
    }
}

/// What the screen shows where the desktop has a color.
fn over(pixel: u32, desktop: u32) -> u32 {
    let [alpha, ..] = channels(pixel);
    let channel = |shift: u32| {
        let (top, below) = (pixel >> shift & 0xFF, desktop >> shift & 0xFF);
        (top + (below * (255 - alpha as u32) + 127) / 255) << shift
    };
    0xFF00_0000 | channel(16) | channel(8) | channel(0)
}

#[test]
fn the_blurred_desktop_comes_in_without_a_jump() {
    const GREY: u32 = 0xFF_80_80_80;
    let mut renderer = Renderer::new(None, SIZE).unwrap();
    let small = Blurred::copy_size(SIZE);
    let plain = flat(small.0, small.1, GREY);
    let dark = draw(&mut renderer, &desktop(1.0));
    renderer.set_backdrop(Blurred::new(small, &plain.pixels));

    // The first and the last frame leave the real desktop as it is.
    let first = draw(&mut renderer, &desktop(0.0));
    assert!(first.pixels.iter().all(|&pixel| pixel == 0));
    // The blur of a plain desktop looks like the desktop, so at any time only the
    // darkness may change what is on the screen.
    let mut last = [0x80; 3];
    for step in 0..=20 {
        let picture = draw(&mut renderer, &desktop(step as f32 / 20.0));
        let [_, now @ ..] = channels(over(picture.at(100, 60), GREY));
        for (last, now) in last.iter_mut().zip(now) {
            assert!((0..=8).contains(&(*last + 1 - now)), "{last} to {now}");
            *last = now;
        }
    }
    let open = draw(&mut renderer, &desktop(1.0));
    // Nothing of the sharp desktop shows through, and it is as dark as before.
    assert!(open.pixels.iter().all(|&pixel| pixel >> 24 == 255));
    for (x, y) in [(0, 0), (100, 60), (199, 119)] {
        assert_close(open.at(x, y), over(dark.at(x, y), GREY), 2);
    }

    // Capture is blocked now, so the next frame has only the darkness.
    renderer.set_backdrop(None);
    assert!(draw(&mut renderer, &desktop(1.0)).pixels == dark.pixels);
}

#[test]
fn a_blurred_desktop_of_another_size_is_refused() {
    let mut renderer = Renderer::new(None, SIZE).unwrap();
    let dark = draw(&mut renderer, &desktop(1.0));
    let (width, height) = SIZE;
    let sizes = [
        (width / 2, height),
        (width, height / 2),
        (width * 2, height),
        (width, height * 2),
        // As many points in all, in rows of another length.
        (height, width),
    ];
    for size in sizes {
        let small = Blurred::copy_size(size);
        let blurred = Blurred::new(small, &flat(small.0, small.1, RED).pixels);
        assert!(blurred.is_some());
        assert!(!renderer.set_backdrop(blurred), "{size:?}");
        let result = draw(&mut renderer, &desktop(1.0));
        assert!(result.pixels == dark.pixels, "{size:?}");
    }
    let small = Blurred::copy_size(SIZE);
    let blurred = Blurred::new(small, &flat(small.0, small.1, RED).pixels);
    assert!(renderer.set_backdrop(blurred));
}

#[test]
fn the_blurred_desktop_is_drawn_only_beside_the_cards() {
    let mut renderer = red();
    let small = Blurred::copy_size(SIZE);
    let left_half = |i: u32| if i % small.0 < small.0 / 2 { RED } else { 0 };
    renderer.set_backdrop(Blurred::new(
        small,
        &picture(small.0, small.1, left_half).pixels,
    ));
    let mut frame = card(|_| ());
    frame.dim = DIM;
    let result = draw(&mut renderer, &frame);
    assert_close(result.at(61, 60), RED, 1);
    assert_close(result.at(139, 60), RED, 1);
    let [left, right] = [2, 197].map(|x| channels(result.at(x, 60))[1]);
    assert!(left > right + 40, "{left} {right}");
}

#[test]
fn an_icon_fits_the_card() {
    assert_eq!(icon_size((48.0, 48.0), (400.0, 192.0)), (48.0, 48.0));
    assert_eq!(icon_size((48.0, 24.0), (4000.0, 3000.0)), (96.0, 48.0));
    assert_eq!(icon_size((100.0, 100.0), (400.0, 50.0)).0.round(), 30.0);
}

/// Prints how long each part of a frame takes on one thread.
#[test]
#[ignore = "measures time"]
fn frame_time() {
    use std::time::Instant;
    let (w, h) = (2560u32, 1600u32);
    let cards = (0..10)
        .map(|_| Card {
            place: None,
            aspect: 1.6,
        })
        .collect();
    let mut scene = Scene::new((w as f32, h as f32), 1.5, cards, false, true);
    let mut renderer = Renderer::new(None, (w, h)).unwrap();
    renderer.make_room(10);
    for i in 0..10 {
        set_picture(&mut renderer, i, &noise(1100, 688));
        scene.picture_arrived(i);
    }
    for _ in 0..60 {
        scene.step(0.016);
    }
    scene.drag(1.0);
    scene.step(0.016);
    scene.step(0.016);
    let frame = scene.frame();
    println!("{} dots, {} cards", frame.dots.len(), frame.cards.len());
    let mut pixels = vec![0u32; (w * h) as usize];
    let small = Blurred::copy_size((w, h));
    let blurred = Blurred::new(small, &noise(small.0, small.1).pixels);
    let mut best = |label: &str, frame: &Frame, backdrop: Option<&Blurred>| {
        let sources = Sources {
            windows: &renderer.windows,
            backdrop,
        };
        let prepared = PreparedFrame::new(frame, &renderer.windows, w, h, 1.5);
        let time = (0..15)
            .map(|_| {
                let began = Instant::now();
                render_rows(&prepared, &sources, &mut pixels, w as usize, 0);
                began.elapsed().as_secs_f64() * 1000.0
            })
            .fold(f64::MAX, f64::min);
        println!("{label:<13} {time:6.2} ms");
    };
    best("all", &frame, None);
    best("all, blurred", &frame, blurred.as_ref());
    let empty = Frame {
        dim: frame.dim,
        ..Default::default()
    };
    best("backdrop", &empty, None);
    best("blurred", &empty, blurred.as_ref());
    best(
        "+ dots",
        &Frame {
            dots: frame.dots.clone(),
            ..empty.clone()
        },
        None,
    );
    best(
        "+ cards",
        &Frame {
            cards: frame.cards.clone(),
            ..empty.clone()
        },
        None,
    );
    for card in &frame.cards {
        let label = format!("+ card {}", card.index);
        best(
            &label,
            &Frame {
                cards: vec![*card],
                ..empty.clone()
            },
            None,
        );
    }
}
