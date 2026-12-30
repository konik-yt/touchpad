//! Draws the deck on the CPU, in strips on several threads, and copies the strips
//! to an overlay window. What another card hides is never drawn.
//!
//! No Direct3D, DXGI, or GPU driver DLLs are loaded, keeping memory under a few
//! megabytes even at high resolutions and freeing everything immediately on close.

mod blurred;
mod pool;
mod screen;
#[cfg(test)]
mod tests;

use std::ops::Range;

use windows::Win32::Foundation::HWND;
use windows::core::Result;

use super::previews::{self, Small};
use super::scene::DIM;
use super::{CardView, Frame, Picture};
use crate::matrix::adjugate;
use blurred::BLOCK;
pub use blurred::Blurred;
use screen::Screen;

/// How far the shadow and the green halo reach, in pixels at 96 DPI.
const SHADOW_REACH: f32 = 74.0;
const HALO_REACH: f32 = 47.0;
/// How far the glow of a lit dot reaches, in radii.
const GLOW_REACH: f32 = 4.0;

const BACKDROP_RGB: u32 = 0x06_0B_09;
const BACKDROP: [f32; 3] = rgb(BACKDROP_RGB);
const GREEN: [f32; 3] = rgb(0x34_E0_80);
const GREY: [f32; 3] = rgb(0x70_78_80);
const SURFACE_TOP: [f32; 3] = rgb(0x3D_42_48);
const SURFACE_BOTTOM: [f32; 3] = rgb(0x2F_33_38);

const fn rgb(color: u32) -> [f32; 3] {
    [
        (color >> 16) as f32 / 255.0,
        (color >> 8 & 0xFF) as f32 / 255.0,
        (color & 0xFF) as f32 / 255.0,
    ]
}

/// The channels of a pixel that are mixed at once.
const RB: u32 = 0x00FF_00FF;
const G: u32 = 0x0000_FF00;

/// Mixes the channels in `mask`. Half a step makes the result round.
#[inline(always)]
fn mix(a: u32, b: u32, share: u32, mask: u32) -> u32 {
    let half = mask & 0x0080_0080 | (mask & 0x0000_0100) << 7;
    ((a & mask) * (256 - share) + (b & mask) * share + half) >> 8 & mask
}

/// Perspective span subdivision length for fast card interiors.
const SPAN: usize = 16;
/// How many pixels the soft parts are computed for at once. It fills one AVX2
/// register.
const LANES: usize = 8;

/// 4x4 Bayer matrix normalized to `[-0.5/255, +0.5/255]` for branchless dithering.
const BAYER: [f32; 16] = [
    -0.46875 / 255.0,
    0.03125 / 255.0,
    -0.34375 / 255.0,
    0.15625 / 255.0,
    0.28125 / 255.0,
    -0.21875 / 255.0,
    0.40625 / 255.0,
    -0.09375 / 255.0,
    -0.28125 / 255.0,
    0.21875 / 255.0,
    -0.40625 / 255.0,
    0.09375 / 255.0,
    0.46875 / 255.0,
    -0.03125 / 255.0,
    0.34375 / 255.0,
    -0.15625 / 255.0,
];

pub struct Renderer {
    screen: Screen,
    windows: Vec<Textures>,
    /// What the desktop looks like behind the open deck. Without it, the desktop
    /// is only dark.
    backdrop: Option<Blurred>,
    /// How dark the last frame was, and the rows where it had more than the
    /// darkness. `None` if there is no last frame.
    last: Option<(f32, Range<u32>)>,
}

/// The textures of one window. A missing one is drawn as nothing.
#[derive(Default)]
struct Textures {
    picture: Option<Texture>,
    icon: Option<Picture>,
    title: Option<Picture>,
}

/// An opaque 24-bit BGR texture with up to two smaller mip levels (1/2 and 1/4)
/// so scaled cards stay sharp while using 25% less memory than 32-bit BGRA.
#[derive(Clone)]
pub struct Texture {
    levels: Vec<std::sync::Arc<BgrLevel>>,
    /// How often its sides were halved, from the size of the card.
    detail: u8,
}

struct BgrLevel {
    width: u32,
    height: u32,
    /// Packed B, G, R bytes with 1 trailing padding byte so `u32` unaligned loads
    /// at `idx * 3` never read past the allocation.
    bytes: Vec<u8>,
}

impl Texture {
    /// `None` if the size does not fit the number of pixels, or is too large for
    /// the fixed point numbers that `render_picture` counts with.
    pub fn new((width, height): (u32, u32), pixels: &[u32], detail: u8) -> Option<Self> {
        let count = width as usize * height as usize;
        if count == 0 || count != pixels.len() || width.max(height) > 16_384 {
            return None;
        }
        let mut bytes = Vec::with_capacity(count * 3 + 1);
        for p in pixels {
            let [b, g, r, _] = p.to_le_bytes();
            bytes.extend_from_slice(&[b, g, r]);
        }
        bytes.push(0);
        let mut levels = Vec::with_capacity(3);
        levels.push(std::sync::Arc::new(BgrLevel {
            width,
            height,
            bytes,
        }));
        // Generate up to 2 mip levels (1/2 and 1/4) for smooth minification.
        for _ in 0..2 {
            let prev = levels.last().unwrap();
            if prev.width < 4 || prev.height < 4 {
                break;
            }
            levels.push(std::sync::Arc::new(prev.half()));
        }
        Some(Self { levels, detail })
    }

    /// A copy to keep for later, from the sharpest level that is small enough.
    pub(super) fn small(&self) -> Option<Small> {
        let small = |level: &&std::sync::Arc<BgrLevel>| {
            level.width <= previews::MOST.0 && level.height <= previews::MOST.1
        };
        let level = self.levels.iter().find(small).or(self.levels.last())?;
        Small::shrink(level.width, level.height, 3, &level.bytes)
    }

    /// Frees the levels that are sharper than needed.
    pub(super) fn reduce(&mut self, detail: u8) {
        while self.detail < detail && self.levels.len() > 1 {
            self.levels.remove(0);
            self.detail += 1;
        }
    }

    #[inline]
    fn level(&self, lod: f32) -> Option<&BgrLevel> {
        let idx = if lod < 0.5 {
            0
        } else if lod < 1.5 {
            1
        } else {
            2
        };
        // Drawing mixes neighbours, so a picture one pixel wide is not usable.
        let usable = |level: &&BgrLevel| level.width > 1 && level.height > 1;
        self.levels[..=idx.min(self.levels.len() - 1)]
            .iter()
            .map(std::sync::Arc::as_ref)
            .rfind(usable)
    }
}

impl BgrLevel {
    /// Needs at least two pixels each way.
    fn half(&self) -> Self {
        let (nw, nh) = (self.width / 2, self.height / 2);
        let sw = self.width as usize;
        let mut bytes = Vec::with_capacity(nw as usize * nh as usize * 3 + 1);
        for y in 0..nh as usize {
            let row0 = y * 2 * sw;
            let row1 = row0 + sw;
            for x in 0..nw as usize {
                let sx = x * 2;
                let i00 = (row0 + sx) * 3;
                let i10 = (row0 + sx + 1) * 3;
                let i01 = (row1 + sx) * 3;
                let i11 = (row1 + sx + 1) * 3;
                for c in 0..3 {
                    let sum = u32::from(self.bytes[i00 + c])
                        + u32::from(self.bytes[i10 + c])
                        + u32::from(self.bytes[i01 + c])
                        + u32::from(self.bytes[i11 + c]);
                    bytes.push(((sum + 2) >> 2) as u8);
                }
            }
        }
        bytes.push(0);
        Self {
            width: nw,
            height: nh,
            bytes,
        }
    }

    #[inline(always)]
    fn pixel_u32(&self, idx: usize) -> u32 {
        let off = idx * 3;
        // Safe because `bytes` has 1 trailing padding byte after `width * height * 3`.
        unsafe {
            let p = self.bytes.as_ptr().add(off).cast::<u32>().read_unaligned();
            p & 0x00FF_FFFF
        }
    }

    /// Fast SWAR bilinear sample at normalized `(u, v)` in `[0, 1]`, returning `0xFFRRGGBB`.
    #[inline(always)]
    fn sample_u32(&self, u: f32, v: f32) -> u32 {
        let w = self.width as usize;
        let h = self.height as usize;
        let tx = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let ty = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let x0 = tx as usize;
        let y0 = ty as usize;
        let x1 = (x0 + 1).min(w - 1);
        let y1 = (y0 + 1).min(h - 1);
        let fx = ((tx - x0 as f32) * 256.0 + 0.5) as u32;
        let fy = ((ty - y0 as f32) * 256.0 + 0.5) as u32;

        let r0 = y0 * w;
        let r1 = y1 * w;
        let p00 = self.pixel_u32(r0 + x0);
        let p10 = self.pixel_u32(r0 + x1);
        let p01 = self.pixel_u32(r1 + x0);
        let p11 = self.pixel_u32(r1 + x1);

        let rb = mix(mix(p00, p10, fx, RB), mix(p01, p11, fx, RB), fy, RB);
        let g = mix(mix(p00, p10, fx, G), mix(p01, p11, fx, G), fy, G);
        0xFF00_0000 | rb | g
    }

    /// Bilinear sample returning `[r, g, b]` in `0.0..=1.0`.
    #[inline(always)]
    fn sample_rgb(&self, u: f32, v: f32) -> [f32; 3] {
        let p = self.sample_u32(u, v);
        [
            ((p >> 16) & 0xFF) as f32 * (1.0 / 255.0),
            ((p >> 8) & 0xFF) as f32 * (1.0 / 255.0),
            (p & 0xFF) as f32 * (1.0 / 255.0),
        ]
    }
}

impl Picture {
    /// Whether it has pixels, and as many as its size says.
    fn is_valid(&self) -> bool {
        let count = self.width as usize * self.height as usize;
        count > 0 && count == self.pixels.len()
    }

    /// Bilinear sample returning premultiplied `[r, g, b, a]` in `0.0..=1.0`.
    #[inline(always)]
    fn sample_rgba(&self, u: f32, v: f32) -> [f32; 4] {
        let w = self.width as usize;
        let h = self.height as usize;
        let tx = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let ty = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let x0 = tx as usize;
        let y0 = ty as usize;
        let x1 = (x0 + 1).min(w - 1);
        let y1 = (y0 + 1).min(h - 1);
        let fx = tx - x0 as f32;
        let fy = ty - y0 as f32;
        let ifx = 1.0 - fx;
        let ify = 1.0 - fy;

        let w00 = ifx * ify * (1.0 / 255.0);
        let w10 = fx * ify * (1.0 / 255.0);
        let w01 = ifx * fy * (1.0 / 255.0);
        let w11 = fx * fy * (1.0 / 255.0);

        let r0 = y0 * w;
        let r1 = y1 * w;
        let p00 = self.pixels[r0 + x0];
        let p10 = self.pixels[r0 + x1];
        let p01 = self.pixels[r1 + x0];
        let p11 = self.pixels[r1 + x1];

        let mix = |shift: u32| {
            ((p00 >> shift) & 0xFF) as f32 * w00
                + ((p10 >> shift) & 0xFF) as f32 * w10
                + ((p01 >> shift) & 0xFF) as f32 * w01
                + ((p11 >> shift) & 0xFF) as f32 * w11
        };
        let a = mix(24);
        [mix(16).min(a), mix(8).min(a), mix(0).min(a), a]
    }
}

impl Renderer {
    /// Creates the overlay surface and worker threads. Without a window it draws
    /// into memory, for `read`.
    pub fn new(window: Option<HWND>, size: (u32, u32)) -> Result<Self> {
        Ok(Self {
            screen: Screen::new(window, size)?,
            windows: Vec::new(),
            backdrop: None,
            last: None,
        })
    }

    /// Makes room for `count` windows, which have no pictures yet.
    pub fn make_room(&mut self, count: usize) {
        self.windows.resize_with(count, Textures::default);
    }

    /// Shows a blurred desktop from the next frame on, or the real one again. One
    /// for a screen of another size is refused, because drawing it would read
    /// beyond its points. Returns whether there is a blurred desktop now.
    pub fn set_backdrop(&mut self, backdrop: Option<Blurred>) -> bool {
        let size = self.screen.size();
        self.backdrop = backdrop.filter(|blurred| blurred.fits(size));
        // Every row changes.
        self.last = None;
        self.backdrop.is_some()
    }

    pub fn set_picture(&mut self, index: usize, picture: Texture) {
        if let Some(window) = self.windows.get_mut(index) {
            window.picture = Some(picture);
        }
    }

    /// Frees what a picture has beyond `detail`. The largest number frees all.
    pub fn reduce_picture(&mut self, index: usize, detail: u8) {
        if let Some(window) = self.windows.get_mut(index) {
            if detail == u8::MAX {
                window.picture = None;
            } else if let Some(picture) = &mut window.picture {
                picture.reduce(detail);
            }
        }
    }

    pub fn set_icon(&mut self, index: usize, icon: Picture) {
        if let Some(window) = self.windows.get_mut(index)
            && icon.is_valid()
        {
            window.icon = Some(icon);
        }
    }

    pub fn set_title(&mut self, index: usize, title: Picture) {
        if let Some(window) = self.windows.get_mut(index)
            && title.is_valid()
        {
            window.title = Some(title);
        }
    }

    /// Waits for the next display refresh. Call before `Scene::step` so the frame
    /// reflects the newest touch movement.
    pub fn wait(&self) {
        self.screen.wait();
    }

    /// Draws a frame and shows it. Rows that did not change are left alone.
    pub fn draw(&mut self, frame: &Frame, scale: f32) -> Result<()> {
        let (width, height) = self.screen.size();
        let prepared = PreparedFrame::new(frame, &self.windows, width, height, scale);
        let busy = prepared.rows();
        let rows = match self.last.take() {
            Some((dim, last)) if dim == frame.dim => {
                last.start.min(busy.start)..last.end.max(busy.end)
            }
            _ => 0..height,
        };
        let sources = Sources {
            windows: &self.windows,
            backdrop: self.backdrop.as_ref(),
        };
        self.screen.draw(rows, &|pixels, y| {
            render_rows(&prepared, &sources, pixels, width as usize, y as usize);
        })?;
        self.last = Some((frame.dim, busy));
        Ok(())
    }

    /// The last frame (for unit tests).
    #[cfg(test)]
    pub fn read(&self) -> Result<Picture> {
        self.screen.read()
    }
}

impl PreparedFrame {
    /// The rows that have more than the darkness.
    fn rows(&self) -> Range<u32> {
        let dots = self.dots.iter().map(|dot| (dot.y0, dot.y1));
        let cards = self.cards.iter().map(|card| (card.y0, card.y1));
        let titles = self.titles.iter().map(|title| (title.y0, title.y1));
        let (start, end) = dots
            .chain(cards)
            .chain(titles)
            .fold((self.height, 0), |a, b| (a.0.min(b.0), a.1.max(b.1)));
        start as u32..end as u32
    }
}

/// The pictures that the drawing threads share.
struct Sources<'a> {
    windows: &'a [Textures],
    backdrop: Option<&'a Blurred>,
}

/// Precomputed per-frame data shared read-only across all worker threads.
struct PreparedFrame {
    height: usize,
    dim: f32,
    dots: Vec<PreparedDot>,
    cards: Vec<PreparedCard>,
    titles: Vec<PreparedTitle>,
}

struct PreparedDot {
    cx: f32,
    cy: f32,
    radius: f32,
    lit: f32,
    opacity: f32,
    reach: f32,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
}

struct PreparedCard {
    index: usize,
    /// Inverse 3x3 homography: screen `(sx, sy, 1)` -> `(u*q, v*q, q)`.
    inv: [[f32; 3]; 3],
    /// Projected screen-space corners of the outer quad (for tight scanline clipping).
    corners: [(f32, f32); 4],
    clip_polygon: bool,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    half_w: f32,
    half_h: f32,
    quad_w: f32,
    quad_h: f32,
    /// Inside these, across the full height without the corners and across the
    /// full width without them, a card is only its face.
    inner: [(f32, f32); 2],
    /// Outside of this a card is only its shadow and its halo.
    outer: (f32, f32),
    radius: f32,
    unit: f32,
    opacity: f32,
    shade: f32,
    shadow: f32,
    glow: f32,
    picture_mix: f32,
    half_icon: (f32, f32),
    lod: f32,
    max_pixel: f32,
}

struct PreparedTitle {
    index: usize,
    cx: f32,
    cy: f32,
    inv_w: f32,
    inv_h: f32,
    opacity: f32,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
}

impl PreparedFrame {
    fn new(frame: &Frame, windows: &[Textures], width: u32, height: u32, scale: f32) -> Self {
        let (w, h) = (width as usize, height as usize);

        let mut dots = Vec::with_capacity(frame.dots.len());
        for d in &frame.dots {
            if d.opacity <= 0.0 {
                continue;
            }
            let radius = d.radius.max(0.75);
            let missing = (d.radius / radius).clamp(0.0, 1.0);
            let opacity = d.opacity * missing * missing;
            if opacity <= 0.001 {
                continue;
            }
            let lit = d.lit.clamp(0.0, 1.0);
            let reach = if lit > 0.004 {
                radius * GLOW_REACH
            } else {
                radius
            };
            let pad = reach + 1.0;
            let x0 = ((d.x - pad).floor().max(0.0) as usize).min(w);
            let x1 = ((d.x + pad).ceil().max(0.0) as usize).min(w);
            let y0 = ((d.y - pad).floor().max(0.0) as usize).min(h);
            let y1 = ((d.y + pad).ceil().max(0.0) as usize).min(h);
            if x0 < x1 && y0 < y1 {
                dots.push(PreparedDot {
                    cx: d.x,
                    cy: d.y,
                    radius,
                    lit,
                    opacity,
                    reach,
                    x0,
                    x1,
                    y0,
                    y1,
                });
            }
        }

        let mut cards = Vec::with_capacity(frame.cards.len());
        for c in &frame.cards {
            if let Some(card) = prepare_card(c, windows.get(c.index), w, h, scale) {
                cards.push(card);
            }
        }

        let mut titles = Vec::with_capacity(frame.titles.len());
        for t in &frame.titles {
            if t.opacity <= 0.0 {
                continue;
            }
            let Some(tex) = windows.get(t.index).and_then(|w| w.title.as_ref()) else {
                continue;
            };
            let hw = tex.width as f32 * 0.5;
            let hh = tex.height as f32 * 0.5;
            let x0 = ((t.x - hw).floor().max(0.0) as usize).min(w);
            let x1 = ((t.x + hw).ceil().max(0.0) as usize).min(w);
            let y0 = ((t.y - hh).floor().max(0.0) as usize).min(h);
            let y1 = ((t.y + hh).ceil().max(0.0) as usize).min(h);
            if x0 < x1 && y0 < y1 {
                titles.push(PreparedTitle {
                    index: t.index,
                    cx: t.x,
                    cy: t.y,
                    inv_w: 1.0 / tex.width as f32,
                    inv_h: 1.0 / tex.height as f32,
                    opacity: t.opacity,
                    x0,
                    x1,
                    y0,
                    y1,
                });
            }
        }

        Self {
            height: h,
            dim: frame.dim,
            dots,
            cards,
            titles,
        }
    }
}

fn prepare_card(
    card: &CardView,
    window: Option<&Textures>,
    width: usize,
    height: usize,
    scale: f32,
) -> Option<PreparedCard> {
    if card.opacity <= 0.0 || card.size.0 <= 0.0 || card.size.1 <= 0.0 {
        return None;
    }
    let (cw, ch) = card.size;
    let half_w = cw * 0.5;
    let half_h = ch * 0.5;
    let radius = card.radius.min(half_w).min(half_h);
    let (across_s, down_s) = stretch(&card.matrix, (0.0, 0.0));
    let max_stretch = across_s.max(down_s);
    if max_stretch <= 1e-6 {
        return None;
    }
    let unit = scale / max_stretch;

    let around = if card.shadow > 0.0 {
        SHADOW_REACH * unit
    } else if card.glow > 0.0 {
        HALO_REACH * unit
    } else {
        0.0
    };
    let corners_uv = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    let smallest = corners_uv
        .map(|(x, y)| stretch(&card.matrix, (x * half_w, y * half_h)))
        .into_iter()
        .fold((f32::MAX, f32::MAX), |a, b| (a.0.min(b.0), a.1.min(b.1)));
    let edge = |s: f32, half: f32| (2.0 / s.max(1e-6)).min(half);
    let quad_w = half_w + around + edge(smallest.0, half_w);
    let quad_h = half_h + around + edge(smallest.1, half_h);

    let [ax, ay, _, mid] = card.matrix;
    // Forward 3x3 matrix mapping [u, v, 1]^T -> [sx*w, sy*w, w]^T.
    let m = [
        [ax[0], ay[0], mid[0]],
        [ax[1], ay[1], mid[1]],
        [ax[3], ay[3], mid[3]],
    ];
    let inv = invert_3x3(m)?;

    // Project the 4 outer quad corners in order.
    let mut projected = [(0.0f32, 0.0f32); 4];
    let mut all_in_front = true;
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (i, (cx, cy)) in corners_uv.into_iter().enumerate() {
        let u = cx * quad_w;
        let v = cy * quad_h;
        let w = m[2][0] * u + m[2][1] * v + m[2][2];
        if w <= 1e-4 {
            all_in_front = false;
            break;
        }
        let sx = (m[0][0] * u + m[0][1] * v + m[0][2]) / w;
        let sy = (m[1][0] * u + m[1][1] * v + m[1][2]) / w;
        projected[i] = (sx, sy);
        min_x = min_x.min(sx);
        max_x = max_x.max(sx);
        min_y = min_y.min(sy);
        max_y = max_y.max(sy);
    }

    let (x0, x1, y0, y1) = if all_in_front {
        (
            (min_x.floor().max(0.0) as usize).min(width),
            (max_x.ceil().max(0.0) as usize).min(width),
            (min_y.floor().max(0.0) as usize).min(height),
            (max_y.ceil().max(0.0) as usize).min(height),
        )
    } else {
        (0, width, 0, height)
    };
    if x0 >= x1 || y0 >= y1 {
        return None;
    }

    let has_picture = window.is_some_and(|w| w.picture.is_some());
    let picture_mix = if has_picture { card.picture } else { 0.0 };
    let icon = window.and_then(|w| w.icon.as_ref());
    let icon_sz = icon.map_or((0.0, 0.0), |ic| {
        icon_size((ic.width as f32, ic.height as f32), card.size)
    });

    // Safe inner margin where `inside == 1.0`, `rim == 0.0`, and `around == 0.0`.
    let rim_pad = if card.shadow > 0.0 || card.glow > 0.0 {
        unit
    } else {
        0.0
    };
    let pixel_margin_u = 2.0 / smallest.0.max(1e-6);
    let pixel_margin_v = 2.0 / smallest.1.max(1e-6);
    let (side, top) = (rim_pad + pixel_margin_u, rim_pad + pixel_margin_v);
    let inner = [
        (half_w - radius - side, half_h - top),
        (half_w - side, half_h - radius - top),
    ]
    .map(|(w, h)| (w.max(0.0), h.max(0.0)));

    // The -0.4 below picks a slightly larger level, which keeps pictures sharper.
    let lod = if let Some(pic) = window.and_then(|w| w.picture.as_ref()) {
        let l0 = &pic.levels[0];
        let tex_per_px_u = (l0.width as f32 / cw) / across_s.max(1e-6);
        let tex_per_px_v = (l0.height as f32 / ch) / down_s.max(1e-6);
        tex_per_px_u.max(tex_per_px_v).max(1e-4).log2() - 0.4
    } else {
        0.0
    };
    let max_pixel = 1.0 / smallest.0.min(smallest.1).max(1e-6);
    let border = if card.glow > 0.0 { 2.5 * unit } else { 0.0 };
    let beyond = border + 1.6 * max_pixel;

    Some(PreparedCard {
        index: card.index,
        inv,
        corners: projected,
        clip_polygon: all_in_front,
        x0,
        x1,
        y0,
        y1,
        half_w,
        half_h,
        quad_w,
        quad_h,
        inner,
        outer: (half_w + beyond, half_h + beyond),
        radius,
        unit,
        opacity: card.opacity,
        shade: card.shade,
        shadow: card.shadow,
        glow: card.glow,
        picture_mix,
        half_icon: (icon_sz.0 * 0.5, icon_sz.1 * 0.5),
        lod,
        max_pixel,
    })
}

fn invert_3x3(m: [[f32; 3]; 3]) -> Option<[[f32; 3]; 3]> {
    let columns = [0, 1, 2].map(|i| m.map(|row| row[i]));
    let rows = adjugate(columns);
    let det = m[0][0] * rows[0][0] + m[0][1] * rows[1][0] + m[0][2] * rows[2][0];
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    Some(rows.map(|row| row.map(|value| value * inv)))
}

/// Draws the rows from `top` on that fit into `pixels`.
fn render_rows(
    frame: &PreparedFrame,
    sources: &Sources,
    pixels: &mut [u32],
    width: usize,
    top: usize,
) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
        // Safety: the processor has what the function needs.
        unsafe { render_rows_avx2(frame, sources, pixels, width, top) };
        return;
    }
    render_rows_on(frame, sources, pixels, width, top);
}

/// The same code, but the compiler may use the wider instructions.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn render_rows_avx2(
    frame: &PreparedFrame,
    sources: &Sources,
    pixels: &mut [u32],
    width: usize,
    top: usize,
) {
    render_rows_on(frame, sources, pixels, width, top);
}

#[inline(always)]
fn render_rows_on(
    frame: &PreparedFrame,
    sources: &Sources,
    pixels: &mut [u32],
    width: usize,
    top: usize,
) {
    let bottom = top + pixels.len() / width;
    let hits = |y0: usize, y1: usize| y1 > top && y0 < bottom;
    let mut dots = Vec::with_capacity(256);
    dots.extend(frame.dots.iter().filter(|dot| hits(dot.y0, dot.y1)));
    let mut cards = Vec::with_capacity(frame.cards.len());
    // What each card hides, from the back to the front.
    let mut hidden = Vec::with_capacity(frame.cards.len());

    for (row, y) in pixels.chunks_exact_mut(width).zip(top..) {
        cards.clear();
        hidden.clear();
        for card in &frame.cards {
            if (card.y0..card.y1).contains(&y)
                && let Some(line) = CardRow::new(card, y)
            {
                if card.opacity >= 1.0 && !line.face.is_empty() {
                    hidden.push(line.face.clone());
                }
                cards.push((card, line, hidden.len()));
            }
        }

        for part in Gaps::new(0..width, &hidden) {
            match sources.backdrop {
                Some(blurred) if frame.dim > 0.0 => {
                    render_blurred(row, part, y, width, frame.height, frame.dim, blurred);
                }
                _ => render_backdrop(row, part, y, width, frame.height, frame.dim),
            }
        }
        for dot in &dots {
            if (dot.y0..dot.y1).contains(&y) {
                for part in Gaps::new(dot.x0..dot.x1, &hidden) {
                    render_dot(row, part, y, dot);
                }
            }
        }
        for (card, line, in_front) in &cards {
            let window = sources.windows.get(card.index);
            render_card(row, y, card, line, window, &hidden[*in_front..]);
        }
        for title in &frame.titles {
            if (title.y0..title.y1).contains(&y)
                && let Some(texture) = sources
                    .windows
                    .get(title.index)
                    .and_then(|w| w.title.as_ref())
            {
                render_title(row, y, title, texture);
            }
        }
    }
}

/// The parts of a range that nothing hides, from left to right.
struct Gaps<'a> {
    left: Range<usize>,
    hidden: &'a [Range<usize>],
}

impl<'a> Gaps<'a> {
    #[inline(always)]
    fn new(whole: Range<usize>, hidden: &'a [Range<usize>]) -> Self {
        Self {
            left: whole,
            hidden,
        }
    }
}

impl Iterator for Gaps<'_> {
    type Item = Range<usize>;

    #[inline(always)]
    fn next(&mut self) -> Option<Range<usize>> {
        while let Some(over) = self.hidden.iter().find(|h| h.contains(&self.left.start)) {
            self.left.start = over.end;
        }
        if self.left.is_empty() {
            return None;
        }
        let start = self.left.start;
        let mut end = self.left.end;
        for over in self.hidden {
            if over.start > start {
                end = end.min(over.start);
            }
        }
        self.left.start = end;
        Some(start..end)
    }
}

/// One row of a card. The point of the card at a pixel is `(u / q, v / q)`, and
/// each of the three is a start and a step per pixel.
struct CardRow {
    u: (f32, f32),
    v: (f32, f32),
    q: (f32, f32),
    /// Everything, with the shadow and the halo.
    whole: Range<usize>,
    /// The card with its edge.
    card: Range<usize>,
    /// Only the face, with no edge in it.
    face: Range<usize>,
}

impl CardRow {
    #[inline(always)]
    fn new(card: &PreparedCard, y: usize) -> Option<Self> {
        let py = y as f32 + 0.5;
        let (start, end) = if card.clip_polygon {
            scanline_quad_span(&card.corners, py, card.x0, card.x1)
        } else {
            (card.x0, card.x1)
        };
        if start >= end {
            return None;
        }
        let line = |i: usize| (card.inv[i][1] * py + card.inv[i][2], card.inv[i][0]);
        let mut row = Self {
            u: line(0),
            v: line(1),
            q: line(2),
            whole: start..end,
            card: start..end,
            face: end..end,
        };
        let outline = row.inside(card.outer, start..end);
        if outline.is_empty() {
            // The row passes above or below the card, or misses its thin edge.
            row.card = end..end;
            row.face = end..end;
            return Some(row);
        }
        // Rounding may have cut off a pixel of the edge.
        row.card = outline.start.saturating_sub(1).max(start)..(outline.end + 1).min(end);
        let [a, b] = card.inner.map(|size| row.inside(size, row.card.clone()));
        row.face = if a.len() > b.len() { a } else { b };
        if row.face.is_empty() {
            row.face = row.card.end..row.card.end;
        }
        Some(row)
    }

    /// The pixels of `within` whose point is less than `w` and `h` from the middle.
    #[inline(always)]
    fn inside(&self, (w, h): (f32, f32), within: Range<usize>) -> Range<usize> {
        if w <= 0.0 || h <= 0.0 {
            return within.end..within.end;
        }
        let ((u0, du), (v0, dv), (q0, dq)) = (self.u, self.v, self.q);
        let mut lo = within.start as f32 + 0.5;
        let mut hi = within.end as f32 - 0.5;

        // Constrain `a * sx + b >= 0` on `[lo, hi]`.
        let mut constrain = |a: f32, b: f32| -> bool {
            if a > 1e-12 {
                lo = lo.max(-b / a);
            } else if a < -1e-12 {
                hi = hi.min(-b / a);
            } else if b < 0.0 {
                return false;
            }
            lo <= hi
        };

        // q > 0
        if !constrain(dq, q0 - 1e-5) {
            return within.end..within.end;
        }
        // w * q - u >= 0  and  w * q + u >= 0
        if !constrain(w * dq - du, w * q0 - u0) || !constrain(w * dq + du, w * q0 + u0) {
            return within.end..within.end;
        }
        // h * q - v >= 0  and  h * q + v >= 0
        if !constrain(h * dq - dv, h * q0 - v0) || !constrain(h * dq + dv, h * q0 + v0) {
            return within.end..within.end;
        }

        let ix0 = ((lo - 0.5).ceil().max(within.start as f32) as usize).min(within.end);
        let ix1 = (((hi - 0.5).floor() + 1.0).max(ix0 as f32) as usize).min(within.end);
        ix0..ix1
    }
}

#[inline(always)]
fn dither(x: usize, y: usize) -> f32 {
    BAYER[((y & 3) << 2) | (x & 3)]
}

#[inline(always)]
fn render_backdrop(
    row: &mut [u32],
    part: Range<usize>,
    y: usize,
    width: usize,
    height: usize,
    dim: f32,
) {
    if dim <= 0.0 {
        row[part].fill(0);
        return;
    }
    let step = 2.0 / width as f32;
    let my = (y as f32 + 0.5) * 2.0 / height as f32 - 1.0;
    let base = 0.69 + 0.055 * my * my;
    let mut x = part.start;
    for chunk in row[part].chunks_mut(LANES) {
        let grain: [f32; LANES] = std::array::from_fn(|i| dither(x + i, y));
        let mut result = [0u32; LANES];
        for i in 0..LANES {
            let mx = (x as f32 + i as f32 + 0.5) * step - 1.0;
            let alpha = (dim * (base + 0.055 * mx * mx + grain[i])).clamp(0.0, 1.0);
            let a = byte(alpha);
            let [r, g, b] = [0, 1, 2].map(|c| byte(BACKDROP[c] * alpha).min(a));
            result[i] = a << 24 | r << 16 | g << 8 | b;
        }
        chunk.copy_from_slice(&result[..chunk.len()]);
        x += LANES;
    }
}

/// Draws the blurred desktop with the darkness over it. The blur is there to the
/// same degree as the darkness, and covers the real desktop once both are full.
#[inline(always)]
fn render_blurred(
    row: &mut [u32],
    part: Range<usize>,
    y: usize,
    width: usize,
    height: usize,
    dim: f32,
    blurred: &Blurred,
) {
    let there = (dim / DIM).min(1.0);
    let step = 2.0 / width as f32;
    let my = (y as f32 + 0.5) * 2.0 / height as f32 - 1.0;
    let base = 0.69 + 0.055 * my * my;
    let (above, below, down) = blurred.around(y);
    let point = |i: usize| {
        let (above, below) = (above[i], below[i]);
        [0, 1, 2].map(|c| above[c] + (below[c] - above[c]) * down)
    };
    let mut x = part.start / BLOCK * BLOCK;
    while x < part.end {
        let (left, right) = (point(x / BLOCK), point(x / BLOCK + 1));
        let grain: [f32; BLOCK] = std::array::from_fn(|i| dither(x + i, y));
        let mut result = [0u32; BLOCK];
        for i in 0..BLOCK {
            let mx = (x as f32 + i as f32 + 0.5) * step - 1.0;
            let dark = (dim * (base + 0.055 * mx * mx)).min(1.0);
            let light = (1.0 - dark) * there;
            let across = (i as f32 + 0.5) / BLOCK as f32;
            let a = byte(light + dark);
            let [r, g, b] = [0, 1, 2].map(|c| {
                let color = left[c] + (right[c] - left[c]) * across;
                byte(color * light + BACKDROP[c] * dark + grain[i]).min(a)
            });
            result[i] = a << 24 | r << 16 | g << 8 | b;
        }
        let (start, end) = (x.max(part.start), (x + BLOCK).min(part.end));
        row[start..end].copy_from_slice(&result[start - x..end - x]);
        x += BLOCK;
    }
}

/// Turns a number from 0 to 1 into 0 to 255.
#[inline(always)]
fn byte(value: f32) -> u32 {
    // Unlike `clamp`, this turns a value that is not a number into 0.
    #[allow(clippy::manual_clamp)]
    let value = value.max(0.0).min(1.0);
    // Safety: the value fits. Without a check the compiler can convert several
    // at once.
    unsafe { (value * 255.0 + 0.5).to_int_unchecked::<i32>() as u32 }
}

#[inline(always)]
fn render_dot(row: &mut [u32], part: Range<usize>, y: usize, dot: &PreparedDot) {
    let r = dot.radius;
    let inv_r = 1.0 / r;
    let unlit = dot.lit <= 0.004;
    let max_d2 = (dot.reach + 1.0) * (dot.reach + 1.0);

    if unlit {
        let op = dot.opacity;
        let dy = (y as f32 + 0.5) - dot.cy;
        let dy2 = dy * dy;
        for (x, dst) in part.clone().zip(&mut row[part]) {
            let dx = (x as f32 + 0.5) - dot.cx;
            let d2 = dx * dx + dy2;
            if d2 > max_d2 {
                continue;
            }
            let inside = (r - d2.sqrt() + 0.5).clamp(0.0, 1.0);
            let a = inside * op;
            if a <= 0.0 {
                continue;
            }
            let src = [GREY[0] * a, GREY[1] * a, GREY[2] * a, a];
            *dst = blend_over(src, *dst);
        }
        return;
    }

    let inv_glow = 1.0 / (r * GLOW_REACH);
    let lit = dot.lit;
    let op = dot.opacity;
    let dy = (y as f32 + 0.5) - dot.cy;
    let dy2 = dy * dy;
    for (x, dst) in part.clone().zip(&mut row[part]) {
        let dx = (x as f32 + 0.5) - dot.cx;
        let d2 = dx * dx + dy2;
        if d2 > max_d2 {
            continue;
        }
        let dist = d2.sqrt();
        let inside = (r - dist + 0.5).clamp(0.0, 1.0);
        let color = if inside > 0.0 {
            let ax = dx * inv_r;
            let ay = dy * inv_r;
            let az = (1.0 - (ax * ax + ay * ay)).max(0.0).sqrt();
            let light = (ax * -0.44 + ay * -0.56 + az * 0.70).clamp(0.0, 1.0);
            let l2 = light * light;
            let l4 = l2 * l2;
            let l10 = l4 * l4 * l2;
            let spec = 0.65 * l10;
            let g_mul = 0.50 + 0.55 * light;
            let gr = (GREEN[0] * g_mul + (0.88 - GREEN[0] * g_mul) * spec).clamp(0.0, 1.0);
            let gg = (GREEN[1] * g_mul + (1.00 - GREEN[1] * g_mul) * spec).clamp(0.0, 1.0);
            let gb = (GREEN[2] * g_mul + (0.94 - GREEN[2] * g_mul) * spec).clamp(0.0, 1.0);
            let cr = GREY[0] + (gr - GREY[0]) * lit;
            let cg = GREY[1] + (gg - GREY[1]) * lit;
            let cb = GREY[2] + (gb - GREY[2]) * lit;
            [cr * inside, cg * inside, cb * inside, inside]
        } else {
            [0.0; 4]
        };

        let fade = (1.0 - dist * inv_glow).clamp(0.0, 1.0);
        let glow = 0.42 * lit * fade * fade * fade;
        let below = [GREEN[0] * glow, GREEN[1] * glow, GREEN[2] * glow, glow];
        let inv_a = 1.0 - color[3];
        let out = [
            (color[0] + below[0] * inv_a) * op,
            (color[1] + below[1] * inv_a) * op,
            (color[2] + below[2] * inv_a) * op,
            (color[3] + below[3] * inv_a) * op,
        ];
        if out[3] > 0.0 {
            *dst = blend_over(out, *dst);
        }
    }
}

#[inline(always)]
fn render_card(
    row: &mut [u32],
    y: usize,
    card: &PreparedCard,
    line: &CardRow,
    window: Option<&Textures>,
    hidden: &[Range<usize>],
) {
    let level = window
        .and_then(|w| w.picture.as_ref())
        .and_then(|p| p.level(card.lod));
    let icon = window.and_then(|w| w.icon.as_ref());
    let CardRow {
        whole,
        card: edge,
        face,
        ..
    } = line;

    if card.shadow > 0.0 || card.glow > 0.0 {
        for side in [whole.start..edge.start, edge.end..whole.end] {
            for part in Gaps::new(side, hidden) {
                render_around(row, part, y, card, line);
            }
        }
    }
    for side in [edge.start..face.start, face.end..edge.end] {
        for part in Gaps::new(side, hidden) {
            render_exact(row, part, y, card, line, level, icon);
        }
    }

    // The face can be made of a few simple layers, unless both the card and the
    // picture on it are see-through.
    let mix = if level.is_some() {
        card.picture_mix
    } else {
        0.0
    };
    let whole_picture = mix >= 0.999;
    if mix > 0.001 && !whole_picture && card.opacity < 1.0 {
        for part in Gaps::new(face.clone(), hidden) {
            render_exact(row, part, y, card, line, level, icon);
        }
        return;
    }
    let op = (card.opacity.clamp(0.0, 1.0) * 256.0 + 0.5) as u32;
    // The icon is part of the surface, so only the pixels with it need more work.
    let marked = if whole_picture || icon.is_none() {
        face.end..face.end
    } else {
        let margin = 2.0 * card.max_pixel;
        let size = (card.half_icon.0 + margin, card.half_icon.1 + margin);
        let marked = line.inside(size, face.clone());
        if marked.is_empty() {
            face.end..face.end
        } else {
            marked
        }
    };
    for side in [face.start..marked.start, marked.end..face.end] {
        for part in Gaps::new(side, hidden) {
            if !whole_picture {
                render_surface(row, part.clone(), y, card, line, op);
            }
            if let Some(level) = level
                && mix > 0.001
            {
                let op = if whole_picture {
                    op
                } else {
                    (mix * 256.0 + 0.5) as u32
                };
                render_picture(row, part, card, line, level, op);
            }
        }
    }
    for part in Gaps::new(marked, hidden) {
        render_exact(row, part, y, card, line, level, icon);
    }
}

/// Draws every pixel with all that can be there.
#[inline(always)]
fn render_exact(
    row: &mut [u32],
    part: Range<usize>,
    y: usize,
    card: &PreparedCard,
    line: &CardRow,
    level: Option<&BgrLevel>,
    icon: Option<&Picture>,
) {
    for x in part {
        card_pixel(row, x, y, line.u.0, line.v.0, line.q.0, card, level, icon);
    }
}

/// Draws the shadow and the halo outside of a card, several pixels at once.
#[inline(always)]
fn render_around(
    row: &mut [u32],
    part: Range<usize>,
    y: usize,
    card: &PreparedCard,
    line: &CardRow,
) {
    let sigma = 1.0 / (20.0 * card.unit * std::f32::consts::SQRT_2);
    let (half_w, half_h) = (card.half_w, card.half_h);
    let dark = 0.55 * 0.25 * card.shadow;
    let per_unit = 1.0 / card.unit;
    let mut x = part.start;
    for chunk in row[part].chunks_mut(LANES) {
        let grain: [f32; LANES] = std::array::from_fn(|i| dither(x + i, y));
        let mut below = [0u32; LANES];
        below[..chunk.len()].copy_from_slice(chunk);
        let mut result = [0u32; LANES];
        for i in 0..LANES {
            let px = x as f32 + i as f32 + 0.5;
            let q = 1.0 / (line.q.0 + line.q.1 * px);
            let at_x = (line.u.0 + line.u.1 * px) * q;
            let at_y = (line.v.0 + line.v.1 * px) * q;
            let shown = (at_x.abs() <= card.quad_w) & (at_y.abs() <= card.quad_h) & (q > 0.0);

            let low = at_y - 14.0 * card.unit;
            let across = erf_approx((half_w - at_x) * sigma) + erf_approx((half_w + at_x) * sigma);
            let down = erf_approx((half_h - low) * sigma) + erf_approx((half_h + low) * sigma);
            let shadow = (dark * across * down + grain[i] * card.shadow).clamp(0.0, 1.0);

            let bx = (at_x.abs() - half_w + card.radius).max(0.0);
            let by = (at_y.abs() - half_h + card.radius).max(0.0);
            let edge = (bx * bx + by * by).sqrt() - card.radius;
            let away = (edge * per_unit - 2.5).max(0.0);
            let fade = (1.0 - away / 44.0).max(0.0);
            let halo = 0.42 * card.glow * fade * fade * decay(away.min(44.0) / 13.0);

            let opacity = if shown { card.opacity } else { 0.0 };
            let alpha = (halo + shadow * (1.0 - halo)) * opacity;
            let halo = halo * opacity;
            let keep = (1.0 - alpha) * (1.0 / 255.0);
            let old = |shift: u32| (below[i] >> shift & 0xFF) as i32 as f32 * keep;
            let a = byte(alpha + old(24));
            let r = byte(GREEN[0] * halo + old(16)).min(a);
            let g = byte(GREEN[1] * halo + old(8)).min(a);
            let b = byte(GREEN[2] * halo + old(0)).min(a);
            result[i] = a << 24 | r << 16 | g << 8 | b;
        }
        chunk.copy_from_slice(&result[..chunk.len()]);
        x += LANES;
    }
}

/// Close to `exp(-x)` for `x` from 0 to 4, without a call that the compiler
/// cannot do for several numbers at once.
#[inline(always)]
fn decay(x: f32) -> f32 {
    let mut result = 1.0 - x * (1.0 / 256.0);
    for _ in 0..8 {
        result *= result;
    }
    result
}

/// Finds the horizontal pixel span `[rx0, rx1)` where a convex projected quad
/// intersects scanline `py`.
#[inline(always)]
fn scanline_quad_span(
    corners: &[(f32, f32); 4],
    py: f32,
    clamp_x0: usize,
    clamp_x1: usize,
) -> (usize, usize) {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    for i in 0..4 {
        let (x0, y0) = corners[i];
        let (x1, y1) = corners[(i + 1) & 3];
        if (y0 <= py && y1 >= py) || (y1 <= py && y0 >= py) {
            let dy = y1 - y0;
            if dy.abs() < 1e-6 {
                min_x = min_x.min(x0).min(x1);
                max_x = max_x.max(x0).max(x1);
            } else {
                let x = x0 + (py - y0) * (x1 - x0) / dy;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
            }
        }
    }
    if min_x > max_x {
        return (clamp_x1, clamp_x1);
    }
    let rx0 = (min_x.floor().max(0.0) as usize).clamp(clamp_x0, clamp_x1);
    let rx1 = (max_x.ceil().max(0.0) as usize).clamp(clamp_x0, clamp_x1);
    (rx0, rx1)
}

/// Draws the picture of a window on the face of its card.
#[inline(always)]
fn render_picture(
    row: &mut [u32],
    part: Range<usize>,
    card: &PreparedCard,
    line: &CardRow,
    level: &BgrLevel,
    op: u32,
) {
    let (w, h) = (level.width as usize, level.height as usize);
    let (to_x, to_y) = (0.5 / card.half_w * w as f32, 0.5 / card.half_h * h as f32);
    // Stops a hair before the last pixel, so there is always a next one to mix with.
    let fixed = |value: f32, length: usize| {
        ((value * 65536.0) as i32).clamp(0, ((length as i32 - 1) << 16) - 1)
    };
    let texel = |x: usize| {
        let px = x as f32 + 0.5;
        let q = 1.0 / (line.q.0 + line.q.1 * px);
        let tx = (line.u.0 + line.u.1 * px) * q * to_x + w as f32 * 0.5 - 0.5;
        let ty = (line.v.0 + line.v.1 * px) * q * to_y + h as f32 * 0.5 - 0.5;
        (fixed(tx, w), fixed(ty, h))
    };
    let shade = (card.shade.clamp(0.0, 1.0) * 256.0 + 0.5) as u32;
    let keep = 256 - shade;
    let shade_rb = (BACKDROP_RGB & RB) * shade + 0x0080_0080;
    let shade_g = (BACKDROP_RGB & G) * shade + 0x0000_8000;

    let mut start = part.start;
    while start < part.end {
        // Between a few exact points the picture is close to a straight line.
        let end = (start + SPAN).min(part.end);
        let (mut tx, mut ty) = texel(start);
        let steps = (end - start - 1).max(1) as i32;
        let (last_x, last_y) = texel(end - 1);
        let (step_x, step_y) = ((last_x - tx) / steps, (last_y - ty) / steps);
        for dst in &mut row[start..end] {
            let (fx, fy) = (
                ((tx & 0xFFFF) as u32 + 128) >> 8,
                ((ty & 0xFFFF) as u32 + 128) >> 8,
            );
            let at = (ty >> 16) as usize * w + (tx >> 16) as usize;
            let (p00, p10) = (level.pixel_u32(at), level.pixel_u32(at + 1));
            let (p01, p11) = (level.pixel_u32(at + w), level.pixel_u32(at + w + 1));
            let rb = mix(mix(p00, p10, fx, RB), mix(p01, p11, fx, RB), fy, RB);
            let g = mix(mix(p00, p10, fx, G), mix(p01, p11, fx, G), fy, G);
            let rb = (rb * keep + shade_rb) >> 8 & RB;
            let g = (g * keep + shade_g) >> 8 & G;
            *dst = if op >= 256 {
                0xFF00_0000 | rb | g
            } else {
                blend_face(rb, g, op, *dst)
            };
            tx += step_x;
            ty += step_y;
        }
        start = end;
    }
}

/// Puts a solid colour with an opacity from 0 to 256 over a pixel.
#[inline(always)]
fn blend_face(rb: u32, g: u32, op: u32, below: u32) -> u32 {
    let rest = 256 - op;
    let rb = (rb * op + (below & 0x00FF_00FF) * rest + 0x0080_0080) >> 8 & 0x00FF_00FF;
    let g = (g * op + (below & 0x0000_FF00) * rest + 0x0000_8000) >> 8 & 0x0000_FF00;
    let a = ((255 * op + (below >> 24) * rest + 128) >> 8).min(255);
    a << 24 | rb | g
}

/// Draws the surface that a card has where it has no picture.
#[inline(always)]
fn render_surface(
    row: &mut [u32],
    part: Range<usize>,
    y: usize,
    card: &PreparedCard,
    line: &CardRow,
    op_i: u32,
) {
    let (ix0, ix1) = (part.start, part.end);
    let ((v_row, dv_dx), (q_row, dq_dx)) = (line.v, line.q);
    let (half_h, shade) = (card.half_h, card.shade);
    let inv_2hh = 0.5 / half_h;
    let keep = 1.0 - shade;
    let top_r = (SURFACE_TOP[0] * keep + BACKDROP[0] * shade) * 255.0;
    let top_g = (SURFACE_TOP[1] * keep + BACKDROP[1] * shade) * 255.0;
    let top_b = (SURFACE_TOP[2] * keep + BACKDROP[2] * shade) * 255.0;
    let bot_r = (SURFACE_BOTTOM[0] * keep + BACKDROP[0] * shade) * 255.0;
    let bot_g = (SURFACE_BOTTOM[1] * keep + BACKDROP[1] * shade) * 255.0;
    let bot_b = (SURFACE_BOTTOM[2] * keep + BACKDROP[2] * shade) * 255.0;
    let dr = bot_r - top_r;
    let dg = bot_g - top_g;
    let db = bot_b - top_b;
    let bayer_row = (y & 3) << 2;

    let mut x = ix0;
    while x < ix1 {
        let end = (x + SPAN).min(ix1);
        let px0 = x as f32 + 0.5;
        let h0 = ((v_row + dv_dx * px0) / (q_row + dq_dx * px0) * inv_2hh + 0.5).clamp(0.0, 1.0);
        let step_h = if end - x > 1 {
            let px1 = (end - 1) as f32 + 0.5;
            let h1 =
                ((v_row + dv_dx * px1) / (q_row + dq_dx * px1) * inv_2hh + 0.5).clamp(0.0, 1.0);
            (h1 - h0) / (end - 1 - x) as f32
        } else {
            0.0
        };
        let mut h = h0;
        for (i, dst) in row[x..end].iter_mut().enumerate() {
            let grain = BAYER[bayer_row | ((x + i) & 3)] * keep * 255.0;
            let r = (top_r + dr * h + grain).clamp(0.0, 255.0) as u32;
            let g = (top_g + dg * h + grain).clamp(0.0, 255.0) as u32;
            let b = (top_b + db * h + grain).clamp(0.0, 255.0) as u32;
            if op_i >= 256 {
                *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            } else {
                *dst = blend_face(r << 16 | b, g << 8, op_i, *dst);
            }
            h += step_h;
        }
        x = end;
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn card_pixel(
    row: &mut [u32],
    x: usize,
    y: usize,
    u_row: f32,
    v_row: f32,
    q_row: f32,
    card: &PreparedCard,
    pic_level: Option<&BgrLevel>,
    icon: Option<&Picture>,
) {
    let px = x as f32 + 0.5;
    let inv = card.inv;
    let q = q_row + inv[2][0] * px;
    if q <= 1e-6 {
        return;
    }
    let inv_q = 1.0 / q;
    let at_x = (u_row + inv[0][0] * px) * inv_q;
    let at_y = (v_row + inv[1][0] * px) * inv_q;
    if at_x.abs() > card.quad_w || at_y.abs() > card.quad_h {
        return;
    }

    let beyond_x = at_x.abs() - card.half_w + card.radius;
    let beyond_y = at_y.abs() - card.half_h + card.radius;
    let edge = if beyond_x > 0.0 && beyond_y > 0.0 {
        (beyond_x * beyond_x + beyond_y * beyond_y).sqrt() - card.radius
    } else {
        beyond_x.max(beyond_y) - card.radius
    };

    let grain = dither(x, y);
    // Exact screen-space derivatives `ddx(at)` and `ddy(at)`.
    let rx = (inv[0][0] - inv[2][0] * at_x) * inv_q;
    let ry = (inv[1][0] - inv[2][0] * at_y) * inv_q;
    let bx = (inv[0][1] - inv[2][1] * at_x) * inv_q;
    let by = (inv[1][1] - inv[2][1] * at_y) * inv_q;
    let pixel = card_edge_pixel(at_x, at_y, beyond_x, beyond_y, rx, ry, bx, by);
    let inside = coverage(edge, pixel);

    let face = if inside > 0.0 {
        let mut f = if card.picture_mix >= 0.999
            && let Some(level) = pic_level
        {
            let u = at_x / card.half_w * 0.5 + 0.5;
            let v = at_y / card.half_h * 0.5 + 0.5;
            let rgb = level.sample_rgb(u, v);
            [rgb[0], rgb[1], rgb[2], 1.0]
        } else {
            let h = (at_y / card.half_h * 0.5 + 0.5).clamp(0.0, 1.0);
            let mut f = [
                (SURFACE_TOP[0] + (SURFACE_BOTTOM[0] - SURFACE_TOP[0]) * h + grain).clamp(0.0, 1.0),
                (SURFACE_TOP[1] + (SURFACE_BOTTOM[1] - SURFACE_TOP[1]) * h + grain).clamp(0.0, 1.0),
                (SURFACE_TOP[2] + (SURFACE_BOTTOM[2] - SURFACE_TOP[2]) * h + grain).clamp(0.0, 1.0),
                1.0,
            ];
            if let Some(ic) = icon
                && card.half_icon.0 > 0.0
                && card.half_icon.1 > 0.0
            {
                let ie_x = at_x.abs() - card.half_icon.0;
                let ie_y = at_y.abs() - card.half_icon.1;
                let ip_x = rx.hypot(bx).max(1e-6);
                let ip_y = ry.hypot(by).max(1e-6);
                let mask =
                    (0.5 - ie_x / ip_x).clamp(0.0, 1.0) * (0.5 - ie_y / ip_y).clamp(0.0, 1.0);
                if mask > 0.0 {
                    let u = at_x / card.half_icon.0 * 0.5 + 0.5;
                    let v = at_y / card.half_icon.1 * 0.5 + 0.5;
                    let mark = ic.sample_rgba(u, v);
                    let m = [
                        mark[0] * mask,
                        mark[1] * mask,
                        mark[2] * mask,
                        mark[3] * mask,
                    ];
                    f = over_rgba(m, f);
                }
            }
            if card.picture_mix > 0.0
                && let Some(level) = pic_level
            {
                let u = at_x / card.half_w * 0.5 + 0.5;
                let v = at_y / card.half_h * 0.5 + 0.5;
                let rgb = level.sample_rgb(u, v);
                let p = card.picture_mix;
                f[0] += (rgb[0] - f[0]) * p;
                f[1] += (rgb[1] - f[1]) * p;
                f[2] += (rgb[2] - f[2]) * p;
                f[3] += (1.0 - f[3]) * p;
            }
            f
        };

        let rim_strength = 0.12 * card.shadow.max(card.glow).clamp(0.0, 1.0);
        if rim_strength > 0.0 {
            let rim = inside - coverage(edge + card.unit, pixel);
            if rim > 0.0 {
                let t = rim_strength * rim;
                f[0] += (f[3] - f[0]) * t;
                f[1] += (f[3] - f[1]) * t;
                f[2] += (f[3] - f[2]) * t;
            }
        }
        if card.shade > 0.0 {
            let s = card.shade;
            f[0] += (BACKDROP[0] * f[3] - f[0]) * s;
            f[1] += (BACKDROP[1] * f[3] - f[1]) * s;
            f[2] += (BACKDROP[2] * f[3] - f[2]) * s;
        }
        f
    } else {
        [0.0; 4]
    };

    let around = if inside < 1.0 {
        let mut a = if card.shadow > 0.0 {
            let dark = 0.55
                * card.shadow
                * blurred(
                    at_x,
                    at_y - 14.0 * card.unit,
                    card.half_w,
                    card.half_h,
                    20.0 * card.unit,
                );
            [0.0, 0.0, 0.0, (dark + grain * card.shadow).clamp(0.0, 1.0)]
        } else {
            [0.0; 4]
        };
        if card.glow > 0.0 {
            let thickness = 2.5 * card.unit;
            let away = (edge - thickness).max(0.0) / card.unit;
            let fade = (1.0 - away / 44.0).clamp(0.0, 1.0);
            if fade > 0.0 {
                let halo = 0.42 * card.glow * fade * fade * (-away / 13.0).exp();
                a = over_rgba([GREEN[0] * halo, GREEN[1] * halo, GREEN[2] * halo, halo], a);
            }
            let border = card.glow * coverage(edge - thickness, pixel);
            if border > 0.0 {
                a = over_rgba(
                    [
                        GREEN[0] * border,
                        GREEN[1] * border,
                        GREEN[2] * border,
                        border,
                    ],
                    a,
                );
            }
        }
        a
    } else {
        [0.0; 4]
    };

    let inv_in = 1.0 - inside;
    let op = card.opacity;
    let out = [
        (face[0] * inside + around[0] * inv_in) * op,
        (face[1] * inside + around[1] * inv_in) * op,
        (face[2] * inside + around[2] * inv_in) * op,
        (face[3] * inside + around[3] * inv_in) * op,
    ];
    if out[3] > 0.0 {
        row[x] = blend_over(out, row[x]);
    }
}

#[inline(always)]
fn render_title(row: &mut [u32], y: usize, title: &PreparedTitle, tex: &Picture) {
    let op = title.opacity;
    let v = (y as f32 + 0.5 - title.cy) * title.inv_h + 0.5;
    for (x, dst) in row.iter_mut().enumerate().take(title.x1).skip(title.x0) {
        let u = (x as f32 + 0.5 - title.cx) * title.inv_w + 0.5;
        let c = tex.sample_rgba(u, v);
        let out = [c[0] * op, c[1] * op, c[2] * op, c[3] * op];
        if out[3] > 0.0 {
            *dst = blend_over(out, *dst);
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn card_edge_pixel(
    at_x: f32,
    at_y: f32,
    beyond_x: f32,
    beyond_y: f32,
    rx: f32,
    ry: f32,
    bx: f32,
    by: f32,
) -> f32 {
    let (mut out_x, mut out_y) = if beyond_x > 0.0 && beyond_y > 0.0 {
        let len = (beyond_x * beyond_x + beyond_y * beyond_y).sqrt();
        (beyond_x / len, beyond_y / len)
    } else if beyond_x > beyond_y {
        (1.0, 0.0)
    } else {
        (0.0, 1.0)
    };
    if at_x < 0.0 {
        out_x = -out_x;
    }
    if at_y < 0.0 {
        out_y = -out_y;
    }
    let dx = out_x * rx + out_y * ry;
    let dy = out_x * bx + out_y * by;
    (dx * dx + dy * dy).sqrt().max(1e-6)
}

#[inline(always)]
fn coverage(distance: f32, pixel: f32) -> f32 {
    (0.5 - distance / pixel).clamp(0.0, 1.0)
}

#[inline(always)]
fn erf_approx(x: f32) -> f32 {
    let a = x.abs();
    let r = 1.0 + (0.278393 + (0.230389 + 0.078108 * a * a) * a) * a;
    let r2 = r * r;
    (1.0 - 1.0 / (r2 * r2)).copysign(x)
}

#[inline(always)]
fn blurred(ax: f32, ay: f32, hw: f32, hh: f32, sigma: f32) -> f32 {
    let inv = 1.0 / (sigma * std::f32::consts::SQRT_2);
    let sx = erf_approx((hw - ax) * inv) + erf_approx((hw + ax) * inv);
    let sy = erf_approx((hh - ay) * inv) + erf_approx((hh + ay) * inv);
    sx * sy * 0.25
}

#[inline(always)]
fn over_rgba(top: [f32; 4], below: [f32; 4]) -> [f32; 4] {
    let inv = 1.0 - top[3];
    [
        top[0] + below[0] * inv,
        top[1] + below[1] * inv,
        top[2] + below[2] * inv,
        top[3] + below[3] * inv,
    ]
}

/// Composites premultiplied `src` (`[r, g, b, a]` in `0..=1`) over packed `0xAARRGGBB`.
#[inline(always)]
fn blend_over(src: [f32; 4], dst: u32) -> u32 {
    let a = src[3].clamp(0.0, 1.0);
    let r = src[0].clamp(0.0, a);
    let g = src[1].clamp(0.0, a);
    let b = src[2].clamp(0.0, a);
    let (oa, or, og, ob) = if a >= 1.0 || dst == 0 {
        (a, r, g, b)
    } else {
        let inv = (1.0 - a) * (1.0 / 255.0);
        let da = (dst >> 24) as f32 * inv;
        let dr = ((dst >> 16) & 0xFF) as f32 * inv;
        let dg = ((dst >> 8) & 0xFF) as f32 * inv;
        let db = (dst & 0xFF) as f32 * inv;
        (a + da, r + dr, g + dg, b + db)
    };
    let ai = (oa.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let ri = ((or.clamp(0.0, 1.0) * 255.0 + 0.5) as u32).min(ai);
    let gi = ((og.clamp(0.0, 1.0) * 255.0 + 0.5) as u32).min(ai);
    let bi = ((ob.clamp(0.0, 1.0) * 255.0 + 0.5) as u32).min(ai);
    (ai << 24) | (ri << 16) | (gi << 8) | bi
}

/// How many overlay pixels one step to the right and one step down on the card
/// cover, at a point of the card.
fn stretch(matrix: &[[f32; 4]; 4], (x, y): (f32, f32)) -> (f32, f32) {
    let [across, down, _, middle] = matrix;
    let at = |i: usize| x * across[i] + y * down[i] + middle[i];
    let w = at(3);
    let length = |step: &[f32; 4]| {
        let moved = |i: usize| (step[i] * w - at(i) * step[3]) / (w * w);
        moved(0).hypot(moved(1))
    };
    (length(across), length(down))
}

/// An icon keeps its own size on a normal card. It grows up to twice on a large
/// one, where it would look lost, and it never fills a small one.
fn icon_size(icon: (f32, f32), card: (f32, f32)) -> (f32, f32) {
    let room = card.0.min(card.1) / icon.0.max(icon.1);
    let factor = (0.25 * room).clamp(1.0, 2.0).min(0.6 * room);
    (icon.0 * factor, icon.1 * factor)
}
