//! Draws the deck on the CPU in horizontal bands, across a small worker pool,
//! and blits each band to a DWM-composited overlay window.
//!
//! No Direct3D, DXGI, or GPU driver DLLs are loaded, keeping memory under a few
//! megabytes even at high resolutions and freeing everything immediately on close.

mod screen;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::HWND;
use windows::core::Result;

use super::{CardView, Frame, Picture};
use screen::Screen;

/// How far the shadow and the green halo reach, in pixels at 96 DPI.
const SHADOW_REACH: f32 = 74.0;
const HALO_REACH: f32 = 47.0;
/// How far the glow of a lit dot reaches, in radii.
const GLOW_REACH: f32 = 4.0;

const BACKDROP: [f32; 3] = [
    0x06 as f32 / 255.0,
    0x0B as f32 / 255.0,
    0x09 as f32 / 255.0,
];
const GREEN: [f32; 3] = [
    0x34 as f32 / 255.0,
    0xE0 as f32 / 255.0,
    0x80 as f32 / 255.0,
];
const GREY: [f32; 3] = [
    0x70 as f32 / 255.0,
    0x78 as f32 / 255.0,
    0x80 as f32 / 255.0,
];
const SURFACE_TOP: [f32; 3] = [
    0x3D as f32 / 255.0,
    0x42 as f32 / 255.0,
    0x48 as f32 / 255.0,
];
const SURFACE_BOTTOM: [f32; 3] = [
    0x2F as f32 / 255.0,
    0x33 as f32 / 255.0,
    0x38 as f32 / 255.0,
];

/// Backdrop integer channels for fast interior shading.
const BACKDROP_R: u32 = 0x06;
const BACKDROP_G: u32 = 0x0B;
const BACKDROP_B: u32 = 0x09;

/// Perspective span subdivision length for fast card interiors.
const SPAN: usize = 16;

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
    pool: Option<Pool>,
}

/// The textures of one window. A missing one is drawn as nothing.
#[derive(Default)]
struct Textures {
    picture: Option<OpaqueTexture>,
    icon: Option<AlphaTexture>,
    title: Option<AlphaTexture>,
}

/// An opaque 24-bit BGR texture with up to two smaller mip levels (1/2 and 1/4)
/// so scaled cards stay sharp while using 25% less memory than 32-bit BGRA.
struct OpaqueTexture {
    levels: Vec<BgrLevel>,
}

struct BgrLevel {
    width: u32,
    height: u32,
    /// Packed B, G, R bytes with 1 trailing padding byte so `u32` unaligned loads
    /// at `idx * 3` never read past the allocation.
    bytes: Vec<u8>,
}

/// A premultiplied 32-bit BGRA texture (`0xAARRGGBB`) for icons and titles.
struct AlphaTexture {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

impl OpaqueTexture {
    fn new(picture: &Picture) -> Self {
        let count = picture.width as usize * picture.height as usize;
        let mut bytes = Vec::with_capacity(count * 3 + 1);
        for &p in &picture.pixels {
            bytes.push((p & 0xFF) as u8);
            bytes.push(((p >> 8) & 0xFF) as u8);
            bytes.push(((p >> 16) & 0xFF) as u8);
        }
        bytes.push(0);
        let mut levels = Vec::with_capacity(3);
        levels.push(BgrLevel {
            width: picture.width,
            height: picture.height,
            bytes,
        });
        // Generate up to 2 mip levels (1/2 and 1/4) for smooth minification.
        for _ in 0..2 {
            let prev = levels.last().unwrap();
            if prev.width < 4 || prev.height < 4 {
                break;
            }
            levels.push(prev.half());
        }
        Self { levels }
    }

    #[inline]
    fn level(&self, lod: f32) -> &BgrLevel {
        let idx = if lod < 0.5 {
            0
        } else if lod < 1.5 {
            1
        } else {
            2
        };
        &self.levels[idx.min(self.levels.len() - 1)]
    }
}

impl BgrLevel {
    fn half(&self) -> Self {
        let nw = (self.width / 2).max(1);
        let nh = (self.height / 2).max(1);
        let sw = self.width as usize;
        let mut bytes = Vec::with_capacity(nw as usize * nh as usize * 3 + 1);
        for y in 0..nh as usize {
            let sy = y * 2;
            let sy1 = (sy + 1).min(self.height as usize - 1);
            let row0 = sy * sw;
            let row1 = sy1 * sw;
            for x in 0..nw as usize {
                let sx = x * 2;
                let sx1 = (sx + 1).min(sw - 1);
                let i00 = (row0 + sx) * 3;
                let i10 = (row0 + sx1) * 3;
                let i01 = (row1 + sx) * 3;
                let i11 = (row1 + sx1) * 3;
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
        let ifx = 256 - fx;
        let ify = 256 - fy;

        let r0 = y0 * w;
        let r1 = y1 * w;
        let p00 = self.pixel_u32(r0 + x0);
        let p10 = self.pixel_u32(r0 + x1);
        let p01 = self.pixel_u32(r1 + x0);
        let p11 = self.pixel_u32(r1 + x1);

        let rb0 =
            ((p00 & 0x00FF_00FF) * ifx + (p10 & 0x00FF_00FF) * fx + 0x0080_0080) >> 8 & 0x00FF_00FF;
        let rb1 =
            ((p01 & 0x00FF_00FF) * ifx + (p11 & 0x00FF_00FF) * fx + 0x0080_0080) >> 8 & 0x00FF_00FF;
        let rb = (rb0 * ify + rb1 * fy + 0x0080_0080) >> 8 & 0x00FF_00FF;

        let g0 =
            ((p00 & 0x0000_FF00) * ifx + (p10 & 0x0000_FF00) * fx + 0x0000_8000) >> 8 & 0x0000_FF00;
        let g1 =
            ((p01 & 0x0000_FF00) * ifx + (p11 & 0x0000_FF00) * fx + 0x0000_8000) >> 8 & 0x0000_FF00;
        let g = (g0 * ify + g1 * fy + 0x0000_8000) >> 8 & 0x0000_FF00;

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

impl AlphaTexture {
    fn new(picture: &Picture) -> Self {
        Self {
            width: picture.width,
            height: picture.height,
            pixels: picture.pixels.clone(),
        }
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
        let pool = window.map(|_| Pool::new());
        Ok(Self {
            screen: Screen::new(window, size)?,
            windows: Vec::new(),
            pool,
        })
    }

    /// Changes the size of the overlay, for another monitor.
    pub fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        self.screen.resize(size)
    }

    /// Forgets all windows and makes room for `count` new ones.
    pub fn clear(&mut self, count: usize) {
        self.windows.clear();
        self.windows.shrink_to_fit();
        self.windows.resize_with(count, Textures::default);
    }

    pub fn set_picture(&mut self, index: usize, picture: &Picture) -> Result<()> {
        let count = picture.width as usize * picture.height as usize;
        if let Some(window) = self.windows.get_mut(index)
            && count > 0
            && count == picture.pixels.len()
        {
            window.picture = Some(OpaqueTexture::new(picture));
        }
        Ok(())
    }

    pub fn set_icon(&mut self, index: usize, icon: &Picture) -> Result<()> {
        let count = icon.width as usize * icon.height as usize;
        if let Some(window) = self.windows.get_mut(index)
            && count > 0
            && count == icon.pixels.len()
        {
            window.icon = Some(AlphaTexture::new(icon));
        }
        Ok(())
    }

    pub fn set_title(&mut self, index: usize, title: &Picture) -> Result<()> {
        let count = title.width as usize * title.height as usize;
        if let Some(window) = self.windows.get_mut(index)
            && count > 0
            && count == title.pixels.len()
        {
            window.title = Some(AlphaTexture::new(title));
        }
        Ok(())
    }

    /// Waits for the next display refresh. Call before `Scene::step` so the frame
    /// reflects the newest touch movement.
    pub fn wait(&self) {
        self.screen.wait();
    }

    /// Draws a frame band by band and blits it to the overlay.
    pub fn draw(&mut self, frame: &Frame, scale: f32) -> Result<()> {
        let (width, height) = self.screen.size();
        let prepared = PreparedFrame::new(frame, &self.windows, width, height, scale);
        let pool = self.pool.as_ref();
        let windows = &self.windows;
        self.screen.render_bands(|band, y0, rows| {
            if let Some(pool) = pool
                && rows >= 32
                && width >= 256
            {
                pool.render_band(&prepared, windows, band, width as usize, y0, rows);
            } else {
                render_slice(&prepared, windows, band, width as usize, y0, y0, rows);
            }
        })
    }

    /// The last frame (for unit tests).
    #[cfg(test)]
    pub fn read(&self) -> Result<Picture> {
        self.screen.read()
    }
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
    inner_w: f32,
    inner_h: f32,
    radius: f32,
    unit: f32,
    opacity: f32,
    shade: f32,
    shadow: f32,
    glow: f32,
    picture_mix: f32,
    half_icon: (f32, f32),
    lod: f32,
    affine: bool,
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

    // Project the 4 outer quad corners in counter-clockwise order.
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
    let inner_w = (half_w - radius - rim_pad - pixel_margin_u).max(0.0);
    let inner_h = (half_h - radius - rim_pad - pixel_margin_v).max(0.0);

    // Choose mip level matching `MipLODBias = -0.4` from `deck.hlsl`.
    let lod = if let Some(pic) = window.and_then(|w| w.picture.as_ref()) {
        let l0 = &pic.levels[0];
        let tex_per_px_u = (l0.width as f32 / cw) / across_s.max(1e-6);
        let tex_per_px_v = (l0.height as f32 / ch) / down_s.max(1e-6);
        tex_per_px_u.max(tex_per_px_v).max(1e-4).log2() - 0.4
    } else {
        0.0
    };
    let affine = inv[2][0].abs() < 1e-8 && inv[2][1].abs() < 1e-8;
    let max_pixel = 1.0 / smallest.0.min(smallest.1).max(1e-6);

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
        inner_w,
        inner_h,
        radius,
        unit,
        opacity: card.opacity,
        shade: card.shade,
        shadow: card.shadow,
        glow: card.glow,
        picture_mix,
        half_icon: (icon_sz.0 * 0.5, icon_sz.1 * 0.5),
        lod,
        affine,
        max_pixel,
    })
}

fn invert_3x3(m: [[f32; 3]; 3]) -> Option<[[f32; 3]; 3]> {
    let c00 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
    let c01 = m[1][2] * m[2][0] - m[1][0] * m[2][2];
    let c02 = m[1][0] * m[2][1] - m[1][1] * m[2][0];
    let det = m[0][0] * c00 + m[0][1] * c01 + m[0][2] * c02;
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    Some([
        [
            c00 * inv,
            (m[0][2] * m[2][1] - m[0][1] * m[2][2]) * inv,
            (m[0][1] * m[1][2] - m[0][2] * m[1][1]) * inv,
        ],
        [
            c01 * inv,
            (m[0][0] * m[2][2] - m[0][2] * m[2][0]) * inv,
            (m[0][2] * m[1][0] - m[0][0] * m[1][2]) * inv,
        ],
        [
            c02 * inv,
            (m[0][1] * m[2][0] - m[0][0] * m[2][1]) * inv,
            (m[0][0] * m[1][1] - m[0][1] * m[1][0]) * inv,
        ],
    ])
}

/// Renders rows `slice_y0..(slice_y0 + slice_rows)` into `band`, where `band`
/// starts at screen row `band_y0`.
fn render_slice(
    frame: &PreparedFrame,
    windows: &[Textures],
    band: &mut [u32],
    width: usize,
    band_y0: u32,
    slice_y0: u32,
    slice_rows: u32,
) {
    let sy0 = slice_y0 as usize;
    let sy1 = sy0 + slice_rows as usize;
    let by0 = band_y0 as usize;
    let slice_start = (sy0 - by0) * width;
    let slice_end = (sy1 - by0) * width;
    let pixels = &mut band[slice_start..slice_end];

    // 1. Backdrop
    render_backdrop(pixels, width, frame.height, sy0, sy1, frame.dim);

    // 2. Floor dots
    for dot in &frame.dots {
        if dot.y1 > sy0 && dot.y0 < sy1 {
            render_dot(pixels, width, sy0, sy1, dot);
        }
    }

    // 3. Cards (back to front)
    for card in &frame.cards {
        if card.y1 > sy0 && card.y0 < sy1 {
            render_card(pixels, width, sy0, sy1, card, windows.get(card.index));
        }
    }

    // 4. Titles
    for title in &frame.titles {
        if title.y1 > sy0
            && title.y0 < sy1
            && let Some(tex) = windows.get(title.index).and_then(|w| w.title.as_ref())
        {
            render_title(pixels, width, sy0, sy1, title, tex);
        }
    }
}

#[inline(always)]
fn dither(x: usize, y: usize) -> f32 {
    BAYER[((y & 3) << 2) | (x & 3)]
}

fn render_backdrop(
    pixels: &mut [u32],
    width: usize,
    height: usize,
    sy0: usize,
    sy1: usize,
    dim: f32,
) {
    if dim <= 0.0 {
        pixels.fill(0);
        return;
    }
    let inv_w = 2.0 / width as f32;
    let inv_h = 2.0 / height as f32;
    let dim_255 = dim * 255.0;
    for y in sy0..sy1 {
        let my = (y as f32 + 0.5) * inv_h - 1.0;
        let base_y = 0.69 + 0.055 * my * my;
        let bayer_row = (y & 3) << 2;
        let row = &mut pixels[(y - sy0) * width..(y - sy0 + 1) * width];
        let mut mx = 0.5 * inv_w - 1.0;
        for (x, dst) in row.iter_mut().enumerate() {
            let alpha = (dim * (base_y + 0.055 * mx * mx) + BAYER[bayer_row | (x & 3)] * dim)
                .clamp(0.0, 1.0);
            let a = (alpha * 255.0 + 0.5) as u32;
            let r = (BACKDROP[0] * alpha * 255.0 + 0.5) as u32;
            let g = (BACKDROP[1] * alpha * 255.0 + 0.5) as u32;
            let b = (BACKDROP[2] * alpha * 255.0 + 0.5) as u32;
            *dst = (a << 24) | (r.min(a) << 16) | (g.min(a) << 8) | b.min(a);
            mx += inv_w;
        }
        let _ = dim_255;
    }
}

fn render_dot(pixels: &mut [u32], width: usize, sy0: usize, sy1: usize, dot: &PreparedDot) {
    let y0 = dot.y0.max(sy0);
    let y1 = dot.y1.min(sy1);
    let r = dot.radius;
    let inv_r = 1.0 / r;
    let unlit = dot.lit <= 0.004;
    let max_d2 = (dot.reach + 1.0) * (dot.reach + 1.0);

    if unlit {
        let op = dot.opacity;
        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - dot.cy;
            let dy2 = dy * dy;
            let row = &mut pixels[(y - sy0) * width..];
            for (x, dst) in row.iter_mut().enumerate().take(dot.x1).skip(dot.x0) {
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
        }
        return;
    }

    let inv_glow = 1.0 / (r * GLOW_REACH);
    let lit = dot.lit;
    let op = dot.opacity;
    for y in y0..y1 {
        let dy = (y as f32 + 0.5) - dot.cy;
        let dy2 = dy * dy;
        let row = &mut pixels[(y - sy0) * width..];
        for (x, dst) in row.iter_mut().enumerate().take(dot.x1).skip(dot.x0) {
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
}

fn render_card(
    pixels: &mut [u32],
    width: usize,
    sy0: usize,
    sy1: usize,
    card: &PreparedCard,
    window: Option<&Textures>,
) {
    let y0 = card.y0.max(sy0);
    let y1 = card.y1.min(sy1);
    let pic_level = window
        .and_then(|w| w.picture.as_ref())
        .map(|p| p.level(card.lod));
    let icon = window.and_then(|w| w.icon.as_ref());
    let fast_picture = pic_level.is_some()
        && card.picture_mix >= 0.999
        && card.inner_w > 0.0
        && card.inner_h > 0.0;
    let fast_surface =
        card.picture_mix <= 0.001 && icon.is_none() && card.inner_w > 0.0 && card.inner_h > 0.0;

    let inv = card.inv;
    let shade_i = (card.shade.clamp(0.0, 1.0) * 256.0 + 0.5) as u32;
    let op_i = (card.opacity.clamp(0.0, 1.0) * 256.0 + 0.5) as u32;

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let (rx0, rx1) = if card.clip_polygon {
            scanline_quad_span(&card.corners, py, card.x0, card.x1)
        } else {
            (card.x0, card.x1)
        };
        if rx0 >= rx1 {
            continue;
        }
        let row = &mut pixels[(y - sy0) * width..];

        let u_row = inv[0][1] * py + inv[0][2];
        let v_row = inv[1][1] * py + inv[1][2];
        let q_row = inv[2][1] * py + inv[2][2];

        let (ix0, ix1) = if fast_picture || fast_surface {
            interior_span(
                u_row,
                inv[0][0],
                v_row,
                inv[1][0],
                q_row,
                inv[2][0],
                card.inner_w,
                card.inner_h,
                rx0,
                rx1,
            )
        } else {
            (rx1, rx1)
        };

        // Left border
        for x in rx0..ix0 {
            card_pixel(row, x, y, u_row, v_row, q_row, card, pic_level, icon);
        }

        // Fast interior span (no SDF, no shadow, no glow, no rim)
        if ix0 < ix1 {
            if fast_picture {
                let level = pic_level.unwrap();
                render_card_interior(
                    row,
                    ix0,
                    ix1,
                    u_row,
                    inv[0][0],
                    v_row,
                    inv[1][0],
                    q_row,
                    inv[2][0],
                    card.half_w,
                    card.half_h,
                    card.affine,
                    level,
                    shade_i,
                    op_i,
                );
            } else {
                render_surface_interior(
                    row,
                    y,
                    ix0,
                    ix1,
                    v_row,
                    inv[1][0],
                    q_row,
                    inv[2][0],
                    card.half_h,
                    card.shade,
                    op_i,
                );
            }
        }

        // Right border
        for x in ix1..rx1 {
            card_pixel(row, x, y, u_row, v_row, q_row, card, pic_level, icon);
        }
    }
}

/// Finds the horizontal pixel span `[rx0, rx1)` where a convex projected quad
/// intersects scanline `py`.
#[inline]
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

/// Solves `|u(sx)| <= inner_w * q(sx)`, `|v(sx)| <= inner_h * q(sx)`, and `q(sx) > 0`
/// for `sx = x + 0.5` along a scanline, returning the strictly-interior pixel range `[ix0, ix1)`.
#[inline]
#[allow(clippy::too_many_arguments)]
fn interior_span(
    u0: f32,
    du: f32,
    v0: f32,
    dv: f32,
    q0: f32,
    dq: f32,
    inner_w: f32,
    inner_h: f32,
    rx0: usize,
    rx1: usize,
) -> (usize, usize) {
    let mut lo = rx0 as f32 + 0.5;
    let mut hi = rx1 as f32 - 0.5;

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
        return (rx1, rx1);
    }
    // inner_w * q - u >= 0  and  inner_w * q + u >= 0
    if !constrain(inner_w * dq - du, inner_w * q0 - u0)
        || !constrain(inner_w * dq + du, inner_w * q0 + u0)
    {
        return (rx1, rx1);
    }
    // inner_h * q - v >= 0  and  inner_h * q + v >= 0
    if !constrain(inner_h * dq - dv, inner_h * q0 - v0)
        || !constrain(inner_h * dq + dv, inner_h * q0 + v0)
    {
        return (rx1, rx1);
    }

    let ix0 = ((lo - 0.5).ceil().max(rx0 as f32) as usize).min(rx1);
    let ix1 = (((hi - 0.5).floor() + 1.0).max(ix0 as f32) as usize).min(rx1);
    (ix0, ix1)
}

#[allow(clippy::too_many_arguments)]
fn render_card_interior(
    row: &mut [u32],
    ix0: usize,
    ix1: usize,
    u_row: f32,
    du_dx: f32,
    v_row: f32,
    dv_dx: f32,
    q_row: f32,
    dq_dx: f32,
    half_w: f32,
    half_h: f32,
    affine: bool,
    level: &BgrLevel,
    shade_i: u32,
    op_i: u32,
) {
    let inv_2hw = 0.5 / half_w;
    let inv_2hh = 0.5 / half_h;
    let w_f = level.width as f32;
    let h_f = level.height as f32;
    let max_tx = (level.width - 1) as f32;
    let max_ty = (level.height - 1) as f32;
    let w = level.width as usize;
    let h = level.height as usize;

    let mut x = ix0;
    while x < ix1 {
        let end = if affine { ix1 } else { (x + SPAN).min(ix1) };
        let px0 = x as f32 + 0.5;
        let inv_q0 = 1.0 / (q_row + dq_dx * px0);
        let at_u0 = (u_row + du_dx * px0) * inv_q0;
        let at_v0 = (v_row + dv_dx * px0) * inv_q0;
        let mut tx = (at_u0 * inv_2hw + 0.5) * w_f - 0.5;
        let mut ty = (at_v0 * inv_2hh + 0.5) * h_f - 0.5;

        let (step_tx, step_ty) = if end - x > 1 {
            let px1 = (end - 1) as f32 + 0.5;
            let inv_q1 = 1.0 / (q_row + dq_dx * px1);
            let at_u1 = (u_row + du_dx * px1) * inv_q1;
            let at_v1 = (v_row + dv_dx * px1) * inv_q1;
            let tx1 = (at_u1 * inv_2hw + 0.5) * w_f - 0.5;
            let ty1 = (at_v1 * inv_2hh + 0.5) * h_f - 0.5;
            let inv_n = 1.0 / (end - 1 - x) as f32;
            ((tx1 - tx) * inv_n, (ty1 - ty) * inv_n)
        } else {
            (0.0, 0.0)
        };

        for dst in &mut row[x..end] {
            let ctx = tx.clamp(0.0, max_tx);
            let cty = ty.clamp(0.0, max_ty);
            let x0 = ctx as usize;
            let y0 = cty as usize;
            let x1 = (x0 + 1).min(w - 1);
            let y1 = (y0 + 1).min(h - 1);
            let fx = ((ctx - x0 as f32) * 256.0 + 0.5) as u32;
            let fy = ((cty - y0 as f32) * 256.0 + 0.5) as u32;
            let ifx = 256 - fx;
            let ify = 256 - fy;

            let r0 = y0 * w;
            let r1 = y1 * w;
            let p00 = level.pixel_u32(r0 + x0);
            let p10 = level.pixel_u32(r0 + x1);
            let p01 = level.pixel_u32(r1 + x0);
            let p11 = level.pixel_u32(r1 + x1);

            let rb0 = ((p00 & 0x00FF_00FF) * ifx + (p10 & 0x00FF_00FF) * fx + 0x0080_0080) >> 8
                & 0x00FF_00FF;
            let rb1 = ((p01 & 0x00FF_00FF) * ifx + (p11 & 0x00FF_00FF) * fx + 0x0080_0080) >> 8
                & 0x00FF_00FF;
            let mut rb = (rb0 * ify + rb1 * fy + 0x0080_0080) >> 8 & 0x00FF_00FF;

            let g0 = ((p00 & 0x0000_FF00) * ifx + (p10 & 0x0000_FF00) * fx + 0x0000_8000) >> 8
                & 0x0000_FF00;
            let g1 = ((p01 & 0x0000_FF00) * ifx + (p11 & 0x0000_FF00) * fx + 0x0000_8000) >> 8
                & 0x0000_FF00;
            let mut g = (g0 * ify + g1 * fy + 0x0000_8000) >> 8 & 0x0000_FF00;

            if shade_i > 0 {
                let keep = 256 - shade_i;
                let bg_rb = (BACKDROP_R << 16) | BACKDROP_B;
                rb = (rb * keep + bg_rb * shade_i + 0x0080_0080) >> 8 & 0x00FF_00FF;
                g = (g * keep + (BACKDROP_G << 8) * shade_i + 0x0000_8000) >> 8 & 0x0000_FF00;
            }

            if op_i >= 256 {
                *dst = 0xFF00_0000 | rb | g;
            } else {
                let d = *dst;
                let inv_a = 256 - op_i;
                let out_rb =
                    (rb * op_i + (d & 0x00FF_00FF) * inv_a + 0x0080_0080) >> 8 & 0x00FF_00FF;
                let out_g = (g * op_i + (d & 0x0000_FF00) * inv_a + 0x0000_8000) >> 8 & 0x0000_FF00;
                let out_a = ((255 * op_i + (d >> 24) * inv_a + 128) >> 8).min(255);
                *dst = (out_a << 24) | out_rb | out_g;
            }

            tx += step_tx;
            ty += step_ty;
        }
        x = end;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_surface_interior(
    row: &mut [u32],
    y: usize,
    ix0: usize,
    ix1: usize,
    v_row: f32,
    dv_dx: f32,
    q_row: f32,
    dq_dx: f32,
    half_h: f32,
    shade: f32,
    op_i: u32,
) {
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
                let d = *dst;
                let inv_a = 256 - op_i;
                let rb = (r << 16) | b;
                let g8 = g << 8;
                let out_rb =
                    (rb * op_i + (d & 0x00FF_00FF) * inv_a + 0x0080_0080) >> 8 & 0x00FF_00FF;
                let out_g =
                    (g8 * op_i + (d & 0x0000_FF00) * inv_a + 0x0000_8000) >> 8 & 0x0000_FF00;
                let out_a = ((255 * op_i + (d >> 24) * inv_a + 128) >> 8).min(255);
                *dst = (out_a << 24) | out_rb | out_g;
            }
            h += step_h;
        }
        x = end;
    }
}

#[inline]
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
    icon: Option<&AlphaTexture>,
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
    let edge_band = 1.5 * card.max_pixel;

    // Fast strictly-outside path (most shadow/halo pixels): skip derivatives & face.
    if edge > edge_band {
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
            if edge <= thickness + edge_band {
                let rx = (inv[0][0] - inv[2][0] * at_x) * inv_q;
                let ry = (inv[1][0] - inv[2][0] * at_y) * inv_q;
                let bx = (inv[0][1] - inv[2][1] * at_x) * inv_q;
                let by = (inv[1][1] - inv[2][1] * at_y) * inv_q;
                let pixel = card_edge_pixel(at_x, at_y, beyond_x, beyond_y, rx, ry, bx, by);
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
        }
        let op = card.opacity;
        let out = [a[0] * op, a[1] * op, a[2] * op, a[3] * op];
        if out[3] > 0.0 {
            row[x] = blend_over(out, row[x]);
        }
        return;
    }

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

fn render_title(
    pixels: &mut [u32],
    width: usize,
    sy0: usize,
    sy1: usize,
    title: &PreparedTitle,
    tex: &AlphaTexture,
) {
    let y0 = title.y0.max(sy0);
    let y1 = title.y1.min(sy1);
    let op = title.opacity;
    for y in y0..y1 {
        let v = (y as f32 + 0.5 - title.cy) * title.inv_h + 0.5;
        let row = &mut pixels[(y - sy0) * width..];
        for (x, dst) in row.iter_mut().enumerate().take(title.x1).skip(title.x0) {
            let u = (x as f32 + 0.5 - title.cx) * title.inv_w + 0.5;
            let c = tex.sample_rgba(u, v);
            let out = [c[0] * op, c[1] * op, c[2] * op, c[3] * op];
            if out[3] > 0.0 {
                *dst = blend_over(out, *dst);
            }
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
    let y = 1.0 - 1.0 / (r2 * r2);
    if x < 0.0 { -y } else { y }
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

/// Lightweight persistent thread pool for parallel band rendering.
struct Pool {
    state: Arc<PoolState>,
    threads: Vec<JoinHandle<()>>,
    total_workers: usize,
}

struct PoolState {
    lock: Mutex<Job>,
    wake: Condvar,
    done: Condvar,
    remaining: AtomicUsize,
}

#[derive(Clone, Copy)]
struct Job {
    generation: u64,
    quit: bool,
    frame: usize,
    windows: usize,
    windows_len: usize,
    band: usize,
    band_len: usize,
    width: usize,
    band_y0: u32,
    rows: u32,
    total_workers: usize,
}

impl Pool {
    fn new() -> Self {
        let total = thread::available_parallelism()
            .map_or(4, |n| n.get())
            .clamp(1, 12);
        let helpers = total.saturating_sub(1);
        let state = Arc::new(PoolState {
            lock: Mutex::new(Job {
                generation: 0,
                quit: false,
                frame: 0,
                windows: 0,
                windows_len: 0,
                band: 0,
                band_len: 0,
                width: 0,
                band_y0: 0,
                rows: 0,
                total_workers: total,
            }),
            wake: Condvar::new(),
            done: Condvar::new(),
            remaining: AtomicUsize::new(0),
        });
        let mut threads = Vec::with_capacity(helpers);
        for id in 1..=helpers {
            let state = state.clone();
            if let Ok(handle) = thread::Builder::new()
                .stack_size(128 * 1024)
                .spawn(move || worker_loop(id, state))
            {
                threads.push(handle);
            }
        }
        let total_workers = threads.len() + 1;
        Self {
            state,
            threads,
            total_workers,
        }
    }

    fn render_band(
        &self,
        frame: &PreparedFrame,
        windows: &[Textures],
        band: &mut [u32],
        width: usize,
        band_y0: u32,
        rows: u32,
    ) {
        let helpers = self.threads.len();
        if helpers == 0 {
            render_slice(frame, windows, band, width, band_y0, band_y0, rows);
            return;
        }
        let total = self.total_workers;
        self.state.remaining.store(helpers, Ordering::Release);
        {
            let mut job = self.state.lock.lock().unwrap();
            job.generation = job.generation.wrapping_add(1);
            job.frame = (&raw const *frame) as usize;
            job.windows = windows.as_ptr() as usize;
            job.windows_len = windows.len();
            job.band = band.as_mut_ptr() as usize;
            job.band_len = band.len();
            job.width = width;
            job.band_y0 = band_y0;
            job.rows = rows;
            job.total_workers = total;
            self.state.wake.notify_all();
        }

        // Main thread handles slice 0 while helpers handle slices 1..total.
        // Use a disjoint sub-slice so main and helper slices never overlap.
        let (sy0, srows) = slice_range(0, total, band_y0, rows);
        if srows > 0 {
            let main_slice = unsafe {
                std::slice::from_raw_parts_mut(band.as_mut_ptr(), srows as usize * width)
            };
            render_slice(frame, windows, main_slice, width, sy0, sy0, srows);
        }

        // Spin briefly before parking to avoid OS futex latency between bands.
        for _ in 0..256 {
            if self.state.remaining.load(Ordering::Acquire) == 0 {
                return;
            }
            std::hint::spin_loop();
        }
        if self.state.remaining.load(Ordering::Acquire) > 0 {
            let mut guard = self.state.lock.lock().unwrap();
            while self.state.remaining.load(Ordering::Acquire) > 0 {
                guard = self.state.done.wait(guard).unwrap();
            }
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        {
            let mut job = self.state.lock.lock().unwrap();
            job.quit = true;
            self.state.wake.notify_all();
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

fn slice_range(id: usize, total: usize, band_y0: u32, rows: u32) -> (u32, u32) {
    let start = (rows as usize * id / total) as u32;
    let end = (rows as usize * (id + 1) / total) as u32;
    (band_y0 + start, end - start)
}

fn worker_loop(id: usize, state: Arc<PoolState>) {
    let mut seen = 0u64;
    loop {
        let job = {
            let mut guard = state.lock.lock().unwrap();
            while !guard.quit && guard.generation == seen {
                guard = state.wake.wait(guard).unwrap();
            }
            if guard.quit {
                return;
            }
            seen = guard.generation;
            *guard
        };

        let (sy0, srows) = slice_range(id, job.total_workers, job.band_y0, job.rows);
        if srows > 0 {
            // Safety: `render_band` blocks until all workers finish before returning,
            // and each worker writes strictly to its disjoint row sub-slice `[sy0..sy0+srows)`.
            unsafe {
                let frame = &*(job.frame as *const PreparedFrame);
                let windows =
                    std::slice::from_raw_parts(job.windows as *const Textures, job.windows_len);
                let start = (sy0 - job.band_y0) as usize * job.width;
                let len = srows as usize * job.width;
                let band_slice =
                    std::slice::from_raw_parts_mut((job.band as *mut u32).add(start), len);
                render_slice(frame, windows, band_slice, job.width, sy0, sy0, srows);
            }
        }

        if state.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _guard = state.lock.lock().unwrap();
            state.done.notify_one();
        }
    }
}
