//! Draws smooth shapes and text into memory, with transparency.

use std::ptr::null_mut;
use std::sync::Once;

use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::UI::WindowsAndMessaging::HICON;
use windows::core::{HSTRING, PCWSTR};

/// 32-bit colour with the alpha already multiplied in, as Windows expects.
const PIXEL_FORMAT: i32 = 0xE200B;

#[derive(Debug, Clone, Copy)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub font: PCWSTR,
    pub size: f32,
    pub align: Align,
    /// Whether long text continues on the next line instead of being cut.
    pub wrap: bool,
}

/// Colours are 0xAARRGGBB. Drawing errors are ignored, because the worst
/// result is a missing shape.
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    /// GDI+ writes to this memory, so it must not move or resize.
    pixels: Box<[u32]>,
    bitmap: *mut GpBitmap,
    graphics: *mut GpGraphics,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        start();
        let mut pixels = vec![0u32; (width * height) as usize].into_boxed_slice();
        let (mut bitmap, mut graphics) = (null_mut(), null_mut());
        unsafe {
            GdipCreateBitmapFromScan0(
                width,
                height,
                width * 4,
                PIXEL_FORMAT,
                Some(pixels.as_mut_ptr().cast()),
                &mut bitmap,
            );
            GdipGetImageGraphicsContext(bitmap.cast(), &mut graphics);
            GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
            GdipSetTextRenderingHint(graphics, TextRenderingHintAntiAlias);
        }
        Self {
            width,
            height,
            pixels,
            bitmap,
            graphics,
        }
    }

    /// The rows from top to bottom.
    pub fn pixels(&self) -> &[u32] {
        unsafe { GdipFlush(self.graphics, FlushIntentionSync) };
        // GDI+ writes behind Rust's back, so read each value from memory.
        std::hint::black_box(&self.pixels)
    }

    pub fn fill(&mut self, rect: Rect, radius: f32, color: u32) {
        let path = rounded(rect, radius);
        let mut brush: *mut GpSolidFill = null_mut();
        unsafe {
            GdipCreateSolidFill(color, &mut brush);
            GdipFillPath(self.graphics, brush.cast(), path);
            GdipDeleteBrush(brush.cast());
            GdipDeletePath(path);
        }
    }

    pub fn outline(&mut self, rect: Rect, radius: f32, thickness: f32, color: u32) {
        let path = rounded(rect, radius);
        let mut pen = null_mut();
        unsafe {
            GdipCreatePen1(color, thickness, UnitPixel, &mut pen);
            GdipDrawPath(self.graphics, pen, path);
            GdipDeletePen(pen);
            GdipDeletePath(path);
        }
    }

    /// Wrapped text starts at the top of `rect`. Other text is centred vertically.
    pub fn text(&mut self, text: &str, style: Style, rect: Rect, color: u32) {
        let text = HSTRING::from(text);
        // GDI+ leaves this much space on both sides of the text.
        let padding = style.size / 6.0;
        let area = RectF {
            X: rect.x - padding,
            Y: rect.y,
            Width: rect.w + 2.0 * padding,
            Height: rect.h,
        };
        let (mut family, mut face, mut format) = (null_mut(), null_mut(), null_mut());
        let mut brush: *mut GpSolidFill = null_mut();
        let align = match style.align {
            Align::Left => StringAlignmentNear,
            Align::Center => StringAlignmentCenter,
            Align::Right => StringAlignmentFar,
        };
        let (flags, line_align) = if style.wrap {
            (0, StringAlignmentNear)
        } else {
            (StringFormatFlagsNoWrap.0, StringAlignmentCenter)
        };
        unsafe {
            GdipCreateFontFamilyFromName(style.font, null_mut(), &mut family);
            GdipCreateFont(family, style.size, 0, UnitPixel, &mut face);
            GdipCreateStringFormat(flags, 0, &mut format);
            GdipSetStringFormatAlign(format, align);
            GdipSetStringFormatLineAlign(format, line_align);
            GdipSetStringFormatTrimming(format, StringTrimmingEllipsisCharacter);
            GdipCreateSolidFill(color, &mut brush);
            GdipDrawString(self.graphics, &text, -1, face, &area, format, brush.cast());
            GdipDeleteBrush(brush.cast());
            GdipDeleteStringFormat(format);
            GdipDeleteFont(face);
            GdipDeleteFontFamily(family);
        }
    }

    /// The caller destroys the icon.
    pub fn icon(&self) -> HICON {
        let mut icon = HICON::default();
        unsafe { GdipCreateHICONFromBitmap(self.bitmap, &mut icon) };
        icon
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.graphics);
            GdipDisposeImage(self.bitmap.cast());
        }
    }
}

fn rounded(rect: Rect, radius: f32) -> *mut GpPath {
    let d = (radius * 2.0).min(rect.w).min(rect.h).max(0.1);
    let (right, bottom) = (rect.x + rect.w - d, rect.y + rect.h - d);
    let mut path = null_mut();
    unsafe {
        GdipCreatePath(FillModeAlternate, &mut path);
        GdipAddPathArc(path, rect.x, rect.y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, right, rect.y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, right, bottom, d, d, 0.0, 90.0);
        GdipAddPathArc(path, rect.x, bottom, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    }
    path
}

/// GDI+ stays loaded until the process exits.
fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        let mut token = 0;
        unsafe { GdiplusStartup(&mut token, &input, null_mut()) };
    });
}
