use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIDevice,
};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW,
    HDC, HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, w};

use super::*;
use crate::canvas::{Align, Canvas, Rect, Style};

const RED: u32 = 0xFF_C8_14_28;
const SIZE: (u32, u32) = (200, 120);

/// The graphics card and the CPU. Machines without a card run the CPU twice.
fn renderers(size: (u32, u32)) -> [Renderer; 2] {
    let cpu = Gpu::with_driver(D3D_DRIVER_TYPE_WARP).unwrap();
    let cpu = Renderer::with_gpu(cpu, gpu::shaders().unwrap(), None, size).unwrap();
    [Renderer::new(None, size).unwrap(), cpu]
}

fn flat(width: u32, height: u32, color: u32) -> Picture {
    Picture {
        width,
        height,
        pixels: vec![color; (width * height) as usize],
    }
}

/// Every pixel has another colour, so a shift or a blur shows.
fn noise(width: u32, height: u32) -> Picture {
    let pixels = (0..width * height)
        .map(|i| 0xFF00_0000 | (i.wrapping_mul(2_654_435_761) >> 8))
        .collect();
    Picture {
        width,
        height,
        pixels,
    }
}

/// Moves the middle of the card to a place, without turning it.
fn at(x: f32, y: f32) -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [x, y, 0.0, 1.0],
    ]
}

/// An 80 by 60 card with its top left corner at (60, 30), as a real window
/// looks: no shadow, glow or shade.
fn card() -> CardView {
    CardView {
        index: 0,
        size: (80.0, 60.0),
        matrix: at(100.0, 60.0),
        radius: 0.0,
        opacity: 1.0,
        shade: 0.0,
        shadow: 0.0,
        glow: 0.0,
        picture: 1.0,
    }
}

fn frame(card: CardView) -> Frame {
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

/// A card that a camera sees turned around its vertical axis.
fn turned(x: f32, y: f32, degrees: f32, back: f32, distance: f32) -> [[f32; 4]; 4] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let w = |z: f32| z / distance;
    [
        [cos + x * w(sin), y * w(sin), 0.0, w(sin)],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [x * (1.0 + w(back)), y * (1.0 + w(back)), 0.0, 1.0 + w(back)],
    ]
}

#[test]
fn an_empty_frame_is_transparent() {
    for mut renderer in renderers(SIZE) {
        draw(&mut renderer, &frame(card()));
        let picture = draw(&mut renderer, &Frame::default());
        assert_eq!((picture.width, picture.height), SIZE);
        assert!(picture.pixels.iter().all(|&p| p == 0));
    }
}

/// The deck starts and ends on the real window, so a difference would flicker.
#[test]
fn a_card_at_its_window_is_an_exact_copy() {
    for mut renderer in renderers(SIZE) {
        let picture = noise(80, 60);
        renderer.clear(1);
        renderer.set_picture(0, &picture).unwrap();
        let result = draw(&mut renderer, &frame(card()));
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
}

#[test]
fn corners_are_round_and_smooth() {
    for mut renderer in renderers(SIZE) {
        renderer.clear(1);
        renderer.set_picture(0, &flat(80, 60, RED)).unwrap();
        let round = CardView {
            radius: 12.0,
            ..card()
        };
        let result = draw(&mut renderer, &frame(round));
        for (x, y) in [(60, 30), (139, 30), (60, 89), (139, 89)] {
            assert_eq!(result.at(x, y), 0);
        }
        assert_close(result.at(100, 30), RED, 1);
        assert_close(result.at(60, 60), RED, 1);
        let partly = |p: &&u32| (1..255).contains(&(**p >> 24));
        assert!(result.pixels.iter().filter(partly).count() > 20);
    }
}

#[test]
fn opacity_and_shade_change_the_colour() {
    for mut renderer in renderers(SIZE) {
        renderer.clear(1);
        renderer.set_picture(0, &flat(80, 60, RED)).unwrap();
        let mut middle = |card| draw(&mut renderer, &frame(card)).at(100, 60);
        let half = CardView {
            opacity: 0.5,
            ..card()
        };
        assert_close(middle(half), 0x80_64_0A_14, 1);
        let dark = CardView {
            shade: 0.5,
            ..card()
        };
        assert_close(middle(dark), 0xFF_67_10_19, 1);
    }
}

#[test]
fn a_card_without_a_picture_shows_the_icon_on_the_surface() {
    for mut renderer in renderers(SIZE) {
        renderer.clear(2);
        renderer.set_icon(0, &flat(16, 16, 0xFF_00_00_FF)).unwrap();
        let result = draw(&mut renderer, &frame(card()));
        assert_close(result.at(100, 60), 0xFF_00_00_FF, 1);
        assert_close(result.at(100, 31), 0xFF_3D_42_48, 2);
        assert_close(result.at(100, 88), 0xFF_2F_33_38, 2);

        // The picture fades in over it.
        renderer.set_picture(0, &flat(80, 60, RED)).unwrap();
        let half = CardView {
            picture: 0.5,
            ..card()
        };
        let result = draw(&mut renderer, &frame(half));
        assert_close(result.at(100, 60), 0xFF_64_0A_94, 1);
        // The other window has neither.
        let other = CardView { index: 1, ..card() };
        let result = draw(&mut renderer, &frame(other));
        assert_close(result.at(100, 60), 0xFF_36_3B_40, 2);
    }
}

#[test]
fn the_shadow_and_the_glow_lie_around_the_card() {
    for mut renderer in renderers(SIZE) {
        renderer.clear(1);
        renderer.set_picture(0, &flat(80, 60, RED)).unwrap();
        let shadow = CardView {
            shadow: 1.0,
            ..card()
        };
        let result = draw(&mut renderer, &frame(shadow));
        let below = result.at(100, 95);
        assert_eq!(below & 0xFF_FF_FF, 0);
        assert!(below >> 24 > result.at(100, 24) >> 24);
        assert_close(result.at(100, 60), RED, 1);

        let glow = CardView {
            glow: 1.0,
            ..card()
        };
        let result = draw(&mut renderer, &frame(glow));
        assert_close(result.at(100, 91), 0xFF_34_E0_80, 1);
        let halo = channels(result.at(100, 100));
        assert!(halo[0] > 20 && halo[2] > halo[1] && halo[2] > halo[3]);
        assert_close(result.at(100, 60), RED, 1);
    }
}

/// The screen adds these colours to the desktop, so a channel above the alpha
/// would make it too bright.
#[test]
fn no_channel_is_larger_than_the_alpha() {
    for mut renderer in renderers((640, 400)) {
        let picture = draw_deck(&mut renderer, (640, 400), 0.3);
        for &pixel in &picture.pixels {
            let [alpha, colors @ ..] = channels(pixel);
            assert!(colors.into_iter().all(|c| c <= alpha), "{pixel:08X}");
        }
    }
}

#[test]
fn dots_and_titles_are_drawn_at_their_place() {
    for mut renderer in renderers(SIZE) {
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
}

#[test]
fn bad_input_is_ignored() {
    for mut renderer in renderers(SIZE) {
        renderer.clear(1);
        let good = flat(80, 60, RED);
        let short = Picture {
            width: 80,
            height: 61,
            pixels: vec![0; 80 * 60],
        };
        renderer.set_picture(0, &good).unwrap();
        for bad in [&flat(0, 0, 0), &flat(0, 9, 0), &flat(9, 0, 0), &short] {
            renderer.set_picture(0, bad).unwrap();
            renderer.set_icon(0, bad).unwrap();
            renderer.set_title(0, bad).unwrap();
        }
        renderer.set_picture(1, &good).unwrap();
        renderer.set_icon(usize::MAX, &good).unwrap();
        renderer.set_title(9, &good).unwrap();
        let result = draw(&mut renderer, &frame(card()));
        assert_close(result.at(100, 60), RED, 1);

        let bad = [
            CardView {
                size: (0.0, 0.0),
                ..card()
            },
            CardView {
                size: (f32::NAN, 60.0),
                shadow: 1.0,
                ..card()
            },
            CardView {
                matrix: [[0.0; 4]; 4],
                glow: 1.0,
                ..card()
            },
            CardView {
                matrix: [[f32::NAN; 4]; 4],
                ..card()
            },
        ];
        let whole = Frame {
            cards: bad.to_vec(),
            ..Default::default()
        };
        let result = draw(&mut renderer, &whole);
        assert!(result.pixels.iter().all(|&p| p == 0));
    }
}

#[test]
fn a_new_size_and_cleared_windows_work() {
    for mut renderer in renderers(SIZE) {
        renderer.clear(1);
        renderer.set_picture(0, &flat(80, 60, RED)).unwrap();
        renderer.resize((150, 100)).unwrap();
        let result = draw(&mut renderer, &frame(card()));
        assert_eq!((result.width, result.height), (150, 100));
        assert_close(result.at(100, 60), RED, 1);

        renderer.clear(1);
        let result = draw(&mut renderer, &frame(card()));
        assert_close(result.at(100, 60), 0xFF_36_3B_40, 2);

        renderer.resize((0, 0)).unwrap();
        assert_eq!(draw(&mut renderer, &Frame::default()).pixels, [0]);
    }
}

#[test]
fn the_size_on_the_screen_follows_the_matrix() {
    let mut half = at(500.0, 300.0);
    half[0][0] = 0.5;
    half[1][1] = 0.25;
    assert_eq!(stretch(&half, (30.0, -20.0)), (0.5, 0.25));
    // The side of a turned card that is farther away is smaller.
    let turned = turned(500.0, 300.0, 40.0, 0.0, 1000.0);
    assert!(stretch(&turned, (200.0, 0.0)).0 < stretch(&turned, (-200.0, 0.0)).0);
}

#[test]
fn an_icon_fits_the_card() {
    assert_eq!(icon_size((48.0, 48.0), (400.0, 192.0)), (48.0, 48.0));
    assert_eq!(icon_size((48.0, 24.0), (4000.0, 3000.0)), (96.0, 48.0));
    assert_eq!(icon_size((100.0, 100.0), (400.0, 50.0)).0.round(), 30.0);
}

// The made-up deck.

/// A window with a title bar, a side bar and lines of text.
fn made_up_window(width: i32, height: i32, look: usize) -> Picture {
    let (back, bar, accent) = [
        (0xFF_F7_F8_FA, 0xFF_E4_E7_EC, 0xFF_3B_82_F6),
        (0xFF_1C_1F_26, 0xFF_12_14_19, 0xFF_F5_9E_0B),
        (0xFF_FF_FB_F2, 0xFF_F0_E6_D2, 0xFF_D9_46_6F),
        (0xFF_12_24_33, 0xFF_0B_18_24, 0xFF_38_BD_F8),
        (0xFF_FF_FF_FF, 0xFF_ED_E9_FE, 0xFF_7C_3A_ED),
    ][look % 5];
    let (w, h) = (width as f32, height as f32);
    let rect = |x, y, w, h| Rect { x, y, w, h };
    let mut canvas = Canvas::new(width, height);
    canvas.fill(rect(-2.0, -2.0, w + 4.0, h + 4.0), 0.0, back);
    let picture = [
        (w * 0.26, h * 0.16),
        (w * 0.96, h * 0.16),
        (w * 0.96, h * 0.52),
        (w * 0.26, h * 0.52),
    ];
    canvas.gradient(&picture, [picture[0], picture[2]], accent, bar);
    canvas.fill(rect(-2.0, -2.0, w + 4.0, 42.0), 0.0, bar);
    canvas.fill(rect(-2.0, 40.0, w * 0.22, h), 0.0, bar);
    canvas.fill(rect(14.0, 12.0, 16.0, 16.0), 4.0, accent);
    let text = if look % 5 % 2 == 1 {
        0xFF_E6_E8_EC
    } else {
        0xFF_24_28_30
    };
    let style = |size| Style {
        font: w!("Segoe UI"),
        size,
        align: Align::Left,
        wrap: false,
    };
    let name = ["Notes", "Editor", "Recipes", "Weather", "Calendar"][look % 5];
    canvas.text(name, style(15.0), rect(40.0, 0.0, 300.0, 40.0), text);
    for (i, mark) in ["\u{2013}", "\u{25A1}", "\u{2715}"].iter().enumerate() {
        let x = w - 126.0 + 42.0 * i as f32;
        canvas.text(mark, style(14.0), rect(x, 0.0, 30.0, 40.0), text);
    }
    for line in 0..9 {
        let y = 60.0 + 34.0 * line as f32;
        let color = if line == look { accent } else { 0x60_88_90_9C };
        canvas.fill(rect(16.0, y, w * 0.17, 20.0), 6.0, color);
    }
    let words = "A line of small text shows whether the picture stays sharp when it is turned.";
    let mut y = h * 0.56;
    while y < h - 20.0 {
        canvas.text(words, style(15.0), rect(w * 0.26, y, w * 0.7, 22.0), text);
        y += 26.0;
    }
    from_canvas(&canvas)
}

fn made_up_icon(look: usize, size: i32) -> Picture {
    let s = size as f32;
    let whole = Rect {
        x: 0.0,
        y: 0.0,
        w: s,
        h: s,
    };
    let colors = [0xFF_3B_82_F6, 0xFF_F5_9E_0B, 0xFF_D9_46_6F, 0xFF_38_BD_F8];
    let mut canvas = Canvas::new(size, size);
    canvas.fill(whole, s * 0.24, colors[look % 4]);
    let style = Style {
        font: w!("Segoe UI"),
        size: s * 0.6,
        align: Align::Center,
        wrap: false,
    };
    canvas.text("T", style, whole, 0xFF_FF_FF_FF);
    from_canvas(&canvas)
}

fn made_up_title(text: &str, scale: f32) -> Picture {
    let mut canvas = Canvas::new((420.0 * scale) as i32, (32.0 * scale) as i32);
    let whole = Rect {
        x: 0.0,
        y: 0.0,
        w: canvas.width as f32,
        h: canvas.height as f32,
    };
    let style = Style {
        font: w!("Segoe UI"),
        size: 19.0 * scale,
        align: Align::Center,
        wrap: false,
    };
    canvas.text(text, style, whole, 0xFF_F0_F2_F4);
    from_canvas(&canvas)
}

fn from_canvas(canvas: &Canvas) -> Picture {
    Picture {
        width: canvas.width as u32,
        height: canvas.height as u32,
        pixels: canvas.pixels().to_vec(),
    }
}

const COUNT: usize = 9;

fn load_deck(renderer: &mut Renderer, picture: (i32, i32), scale: f32) {
    renderer.clear(COUNT);
    for index in 0..COUNT {
        // One window is minimized and has only an icon.
        if index != 3 {
            let picture = made_up_window(picture.0, picture.1, index);
            renderer.set_picture(index, &picture).unwrap();
        }
        let icon = made_up_icon(index, (48.0 * scale) as i32);
        renderer.set_icon(index, &icon).unwrap();
        let title = made_up_title("Recipes for a rainy day", scale);
        renderer.set_title(index, &title).unwrap();
    }
}

/// Nine cards and about 800 dots. `slide` is how far the deck is between two
/// cards.
fn made_up_deck((width, height): (u32, u32), scale: f32, slide: f32) -> Frame {
    let (width, height) = (width as f32, height as f32);
    let (middle, eye) = (width / 2.0, height * 0.45);
    let size = (width * 0.36, width * 0.36 * 0.625);
    let mut cards: Vec<_> = (0..COUNT)
        .map(|index| {
            let place = index as f32 - 4.0 + slide;
            let side = place.clamp(-1.0, 1.0);
            let x = middle + side * width * 0.235 + (place - side) * width * 0.085;
            let depth = place.abs().min(1.0) * width * 0.16 + place.abs() * width * 0.03;
            let near = 1.0 - place.abs().min(1.0);
            CardView {
                index,
                size,
                matrix: turned(x, eye, -48.0 * side, depth, width * 0.75),
                radius: 10.0 * scale,
                opacity: (4.6 - place.abs()).clamp(0.0, 1.0),
                shade: (0.16 * place.abs()).min(0.7),
                shadow: 1.0,
                glow: near,
                picture: 1.0,
            }
        })
        .collect();
    cards.sort_by(|a, b| a.matrix[3][3].total_cmp(&b.matrix[3][3]).reverse());
    let dots = (0..20)
        .flat_map(|row| (0..41).map(move |column| (row, column)))
        .map(|(row, column)| {
            let away = 1.0 + (19 - row) as f32 * 0.16;
            let x = (column - 20) as f32 * width * 0.052 / away;
            let y = height * 0.52 + height * 0.46 / away;
            let from_card = (x / (width * 0.16)).powi(2) + ((away - 1.9) / 0.7).powi(2);
            let lit = (1.3 - from_card).clamp(0.0, 1.0);
            DotView {
                x: middle + x,
                y: y - lit * 10.0 * scale,
                radius: 4.2 * scale / away * (1.0 + 0.5 * lit),
                lit,
                opacity: (1.15 - away / 4.6).clamp(0.0, 0.85),
            }
        })
        .collect();
    let title = |index, opacity| TitleView {
        index,
        x: middle,
        y: height * 0.80,
        opacity,
    };
    Frame {
        dim: 1.0,
        dots,
        cards,
        titles: vec![title(4, 1.0 - slide), title(5, slide)],
    }
}

fn draw_deck(renderer: &mut Renderer, size: (u32, u32), slide: f32) -> Picture {
    load_deck(renderer, (400, 250), 1.0);
    draw(renderer, &made_up_deck(size, 1.0, slide))
}

fn save(name: &str, picture: &Picture) {
    std::fs::create_dir_all("target/preview").unwrap();
    let bytes: Vec<u8> = picture
        .pixels
        .iter()
        .flat_map(|p| p.to_le_bytes())
        .collect();
    let name = format!("{name}-{}x{}.bgra", picture.width, picture.height);
    std::fs::write(format!("target/preview/{name}"), bytes).unwrap();
}

/// Writes pictures of a made-up deck to `target/preview` for a person to look at.
#[test]
#[ignore = "writes files"]
fn preview() {
    let size = (2560, 1600);
    let mut renderer = Renderer::new(None, size).unwrap();
    load_deck(&mut renderer, (1600, 1000), 2.0);
    for (name, slide) in [("deck-rest", 0.0), ("deck-between", 0.4)] {
        renderer.draw(&made_up_deck(size, 2.0, slide), 2.0).unwrap();
        save(name, &renderer.read().unwrap());
    }
    renderer.resize((1280, 800)).unwrap();
    load_deck(&mut renderer, (1600, 1000), 1.0);
    let small = made_up_deck((1280, 800), 1.0, 0.0);
    save("deck-small", &draw(&mut renderer, &small));
}

/// Prints how long each part takes. Run it with `--release`.
#[test]
#[ignore = "measures time"]
fn timings() {
    let ms = |start: Instant| start.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    let shaders = gpu::compile_all().unwrap();
    println!("shaders alone      {:6.2} ms", ms(start));
    let start = Instant::now();
    let gpu = Gpu::new().unwrap();
    println!("device alone       {:6.2} ms", ms(start));
    let start = Instant::now();
    let shapes = Shapes::new(&gpu, &shaders).unwrap();
    println!("shader objects     {:6.2} ms", ms(start));
    drop((shapes, gpu));

    let mut hidden = Renderer::new(None, (2560, 1600)).unwrap();
    measure(&mut hidden);
    drop(hidden);

    let window = TestWindow::new((2560, 1600));
    let start = Instant::now();
    let mut renderer = Renderer::new(Some(window.handle), (2560, 1600)).unwrap();
    println!("renderer, later    {:6.2} ms", ms(start));
    measure(&mut renderer);
}

fn measure(renderer: &mut Renderer) {
    let ms = |start: Instant| start.elapsed().as_secs_f64() * 1000.0;
    let picture = made_up_window(2560, 1600, 1);
    renderer.clear(COUNT);
    let start = Instant::now();
    for index in 0..COUNT {
        renderer.set_picture(index, &picture).unwrap();
    }
    println!("  one set_picture  {:6.2} ms", ms(start) / COUNT as f64);
    let start = Instant::now();
    let mut times: Vec<_> = (0..60)
        .map(|i| {
            let frame = made_up_deck((2560, 1600), 2.0, i as f32 / 60.0);
            renderer.wait();
            let start = Instant::now();
            renderer.draw(&frame, 2.0).unwrap();
            ms(start)
        })
        .collect();
    let each = ms(start) / 60.0;
    let first = times[0];
    times.sort_by(f64::total_cmp);
    println!("  a frame every    {each:6.2} ms");
    println!(
        "  draw first {first:.2}, median {:.3}, longest {:.2} ms",
        times[30], times[59]
    );
    println!("  GPU memory full  {:6} MB", gpu_memory(&renderer.gpu));
    renderer.clear(0);
    renderer.wait();
    renderer.draw(&Frame::default(), 2.0).unwrap();
    println!("  GPU memory clear {:6} MB", gpu_memory(&renderer.gpu));
}

/// How much memory of the graphics card this process uses.
fn gpu_memory(gpu: &Gpu) -> u64 {
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    unsafe {
        let device: IDXGIDevice = gpu.device.cast().unwrap();
        let adapter: IDXGIAdapter3 = device.GetAdapter().unwrap().cast().unwrap();
        adapter
            .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
            .unwrap();
    }
    info.CurrentUsage / (1 << 20)
}

/// The place of the laptop's own screen. A test never shows a window on the main
/// screen, where a person may be working, so without another one it stops.
fn laptop_screen() -> RECT {
    extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                (*(list.0 as *mut Vec<MONITORINFO>)).push(info);
            }
        }
        true.into()
    }
    let mut monitors: Vec<MONITORINFO> = Vec::new();
    unsafe {
        // Otherwise the places are not in real pixels.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let list = LPARAM(&raw mut monitors as isize);
        EnumDisplayMonitors(None, None, Some(add), list).unwrap();
    }
    monitors
        .iter()
        .filter(|m| m.dwFlags & MONITORINFOF_PRIMARY == 0)
        .map(|m| m.rcMonitor)
        .find(|r| (r.right - r.left, r.bottom - r.top) == (2560, 1600))
        .expect("a 2560 by 1600 screen that is not the main one")
}

/// A window with the styles of the real overlay, at the top left of the laptop's
/// screen. It never becomes the active window.
struct TestWindow {
    handle: HWND,
    corner: POINT,
}

impl TestWindow {
    fn new((width, height): (i32, i32)) -> Self {
        let area = laptop_screen();
        assert!(width <= area.right - area.left && height <= area.bottom - area.top);
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(plain),
                lpszClassName: w!("TouchpadRenderTest"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let handle = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                class.lpszClassName,
                None,
                WS_POPUP,
                area.left,
                area.top,
                width,
                height,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(handle, SW_SHOWNOACTIVATE);
            let corner = POINT {
                x: area.left,
                y: area.top,
            };
            Self { handle, corner }
        }
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.handle) };
    }
}

extern "system" fn plain(window: HWND, message: u32, value: WPARAM, more: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(window, message, value, more) }
}

/// The colours on the real screen from a corner on, without alpha.
fn screen(corner: POINT, (width, height): (i32, i32)) -> Picture {
    let mut pixels = vec![0u32; (width * height) as usize];
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let screen = GetDC(None);
        let copy = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let before = SelectObject(copy, bitmap.into());
        let POINT { x, y } = corner;
        BitBlt(copy, 0, 0, width, height, Some(screen), x, y, SRCCOPY).unwrap();
        SelectObject(copy, before);
        let memory = pixels.as_mut_ptr().cast();
        GetDIBits(
            copy,
            bitmap,
            0,
            height as u32,
            Some(memory),
            &mut info.clone(),
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(copy);
        ReleaseDC(None, screen);
    }
    Picture {
        width: width as u32,
        height: height as u32,
        pixels,
    }
}

#[test]
#[ignore = "shows a window for a moment"]
fn the_deck_appears_on_the_screen_and_lets_clicks_through() {
    let window = TestWindow::new((400, 300));
    let show = |renderer: &mut Renderer, color| {
        renderer.clear(1);
        renderer.set_picture(0, &flat(80, 60, color)).unwrap();
        for _ in 0..5 {
            renderer.wait();
            renderer.draw(&frame(card()), 1.0).unwrap();
        }
        assert_eq!(renderer.read().unwrap().at(100, 60), color);
        std::thread::sleep(Duration::from_millis(150));
        screen(window.corner, (400, 300)).at(100, 60) | 0xFF00_0000
    };
    // The second renderer takes over the window of the first.
    for color in [RED, 0xFF_20_40_E0] {
        let mut renderer = Renderer::new(Some(window.handle), (400, 300)).unwrap();
        assert_close(show(&mut renderer, color), color, 3);
        let place = POINT {
            x: window.corner.x + 100,
            y: window.corner.y + 60,
        };
        unsafe {
            assert_ne!(WindowFromPoint(place), window.handle);
            assert_ne!(GetForegroundWindow(), window.handle);
        }

        renderer.resize((300, 200)).unwrap();
        assert_close(show(&mut renderer, 0xFF_30_C0_50), 0xFF_30_C0_50, 3);

        // Frames follow the screen, and an extra wait does not cost time.
        let start = Instant::now();
        for _ in 0..30 {
            renderer.wait();
            renderer.wait();
            renderer.draw(&frame(card()), 1.0).unwrap();
        }
        let time = start.elapsed();
        println!("30 frames took {time:?}");
        assert!(time < Duration::from_millis(1500));
    }
}
