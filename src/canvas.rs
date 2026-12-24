//! Draws smooth shapes and text into memory, with transparency.

use std::ptr::null_mut;
use std::sync::Once;
use std::sync::atomic::{AtomicPtr, Ordering};

use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, SelectObject,
};
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::UI::WindowsAndMessaging::{HICON, ULW_ALPHA, UpdateLayeredWindow};
use windows::core::{HSTRING, PCWSTR, Result};

/// 32-bit colour with the alpha already multiplied in, as Windows expects.
const PIXEL_FORMAT: i32 = 0xE200B;

/// The fonts from `add_font`.
static FONTS: AtomicPtr<GpFontCollection> = AtomicPtr::new(null_mut());

/// Pixels from the left and from the top.
pub type Point = (f32, f32);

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
    /// Backed directly by a GDI DIB section so `show_on` needs no copy.
    dib: HBITMAP,
    pixels: *mut u32,
    len: usize,
    bitmap: *mut GpBitmap,
    graphics: *mut GpGraphics,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        start();
        let len = (width * height) as usize;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative means the first row is at the top.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let (mut memory, mut bitmap, mut graphics) = (null_mut(), null_mut(), null_mut());
        let dib = unsafe {
            let dib = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut memory, None, 0)
                .unwrap_or_default();
            if !memory.is_null() {
                GdipCreateBitmapFromScan0(
                    width,
                    height,
                    width * 4,
                    PIXEL_FORMAT,
                    Some(memory.cast()),
                    &mut bitmap,
                );
                GdipGetImageGraphicsContext(bitmap.cast(), &mut graphics);
                GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
                GdipSetTextRenderingHint(graphics, TextRenderingHintAntiAlias);
            }
            dib
        };
        Self {
            width,
            height,
            dib,
            pixels: memory.cast(),
            len,
            bitmap,
            graphics,
        }
    }

    /// The rows from top to bottom.
    pub fn pixels(&self) -> &[u32] {
        unsafe {
            GdipFlush(self.graphics, FlushIntentionSync);
            if self.pixels.is_null() {
                return &[];
            }
            std::slice::from_raw_parts(self.pixels, self.len)
        }
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe {
            GdipFlush(self.graphics, FlushIntentionSync);
            if self.pixels.is_null() {
                return &mut [];
            }
            std::slice::from_raw_parts_mut(self.pixels, self.len)
        }
    }

    /// Fills a shape with straight sides.
    pub fn polygon(&mut self, points: &[Point], color: u32) {
        let mut brush: *mut GpSolidFill = null_mut();
        unsafe {
            GdipCreateSolidFill(color, &mut brush);
            self.fill_polygon(points, brush.cast());
        }
    }

    /// Fills a shape with colours that change from one point to the other.
    pub fn gradient(&mut self, points: &[Point], across: [Point; 2], from: u32, to: u32) {
        let [a, b] = across.map(point);
        let mut brush = null_mut();
        unsafe {
            GdipCreateLineBrush(&a, &b, from, to, WrapModeTileFlipXY, &mut brush);
            self.fill_polygon(points, brush.cast());
        }
    }

    unsafe fn fill_polygon(&mut self, points: &[Point], brush: *mut GpBrush) {
        let points: Vec<_> = points.iter().copied().map(point).collect();
        let count = points.len() as i32;
        unsafe {
            GdipFillPolygon(
                self.graphics,
                brush,
                points.as_ptr(),
                count,
                FillModeAlternate,
            );
            GdipDeleteBrush(brush);
        }
    }

    pub fn outline_polygon(&mut self, points: &[Point], thickness: f32, color: u32) {
        let mut closed = points.to_vec();
        closed.extend(points.first());
        self.line(&closed, thickness, color);
    }

    /// Draws a line through every point.
    pub fn line(&mut self, points: &[Point], thickness: f32, color: u32) {
        let points: Vec<_> = points.iter().copied().map(point).collect();
        let mut pen = null_mut();
        unsafe {
            GdipCreatePen1(color, thickness, UnitPixel, &mut pen);
            GdipSetPenLineJoin(pen, LineJoinRound);
            GdipSetPenLineCap197819(pen, LineCapRound, LineCapRound, DashCapFlat);
            GdipDrawLines(self.graphics, pen, points.as_ptr(), points.len() as i32);
            GdipDeletePen(pen);
        }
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
        self.stroke(rect, radius, thickness, color, &[]);
    }

    /// An outline of dashes that are 2.7 and gaps that are 2 times as long as
    /// the line is thick.
    pub fn dashed_outline(&mut self, rect: Rect, radius: f32, thickness: f32, color: u32) {
        self.stroke(rect, radius, thickness, color, &[2.7, 2.0]);
    }

    fn stroke(&mut self, rect: Rect, radius: f32, thickness: f32, color: u32, dashes: &[f32]) {
        let path = rounded(rect, radius);
        let mut pen = null_mut();
        unsafe {
            GdipCreatePen1(color, thickness, UnitPixel, &mut pen);
            if !dashes.is_empty() {
                GdipSetPenDashArray(pen, dashes.as_ptr(), dashes.len() as i32);
            }
            GdipDrawPath(self.graphics, pen, path);
            GdipDeletePen(pen);
            GdipDeletePath(path);
        }
    }

    /// Draws another canvas into `rect`, scaled with smoothing.
    pub fn image(&mut self, image: &Canvas, rect: Rect) {
        unsafe {
            GdipFlush(image.graphics, FlushIntentionSync);
            GdipSetInterpolationMode(self.graphics, InterpolationModeHighQualityBicubic);
            let Rect { x, y, w, h } = rect;
            GdipDrawImageRect(self.graphics, image.bitmap.cast(), x, y, w, h);
        }
    }

    /// Wrapped text starts at the top of `rect`. Other text is centred vertically.
    pub fn text(&mut self, text: &str, style: Style, rect: Rect, color: u32) {
        // GDI+ leaves this much space on both sides of the text.
        let padding = style.size / 6.0;
        let area = RectF {
            X: rect.x - padding,
            Y: rect.y,
            Width: rect.w + 2.0 * padding,
            Height: rect.h,
        };
        let text = HSTRING::from(text);
        let font = OpenFont::new(style);
        let mut brush: *mut GpSolidFill = null_mut();
        unsafe {
            GdipCreateSolidFill(color, &mut brush);
            GdipDrawString(
                self.graphics,
                &text,
                -1,
                font.face,
                &area,
                font.format,
                brush.cast(),
            );
            GdipDeleteBrush(brush.cast());
        }
    }

    /// How wide the text is on one line.
    pub fn text_width(&self, text: &str, style: Style) -> f32 {
        let text = HSTRING::from(text);
        let font = OpenFont::new(style);
        let (space, mut used) = (RectF::default(), RectF::default());
        unsafe {
            GdipMeasureString(
                self.graphics,
                &text,
                -1,
                font.face,
                &space,
                font.format,
                &mut used,
                null_mut(),
                null_mut(),
            )
        };
        (used.Width - style.size / 3.0).max(0.0)
    }

    /// Shows the canvas as the content of a layered window, including its
    /// transparency. Without a position the window stays where it is.
    pub fn show_on(&self, window: HWND, position: Option<POINT>) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        unsafe {
            GdipFlush(self.graphics, FlushIntentionSync);
            let dc = CreateCompatibleDC(None);
            let previous = SelectObject(dc, self.dib.into());
            let result = UpdateLayeredWindow(
                window,
                None,
                position.as_ref().map(std::ptr::from_ref),
                Some(&size),
                Some(dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            SelectObject(dc, previous);
            let _ = DeleteDC(dc);
            result
        }
    }

    /// A copy as a bitmap, with transparency, for a menu. The caller deletes it.
    pub fn bitmap(&self) -> Result<HBITMAP> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width,
                // Negative means the first row is at the top.
                biHeight: -self.height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let pixels = self.pixels();
        unsafe {
            let mut memory = null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut memory, None, 0)?;
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), memory.cast(), pixels.len());
            Result::Ok(bitmap)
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
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
        }
    }
}

struct OpenFont {
    family: *mut GpFontFamily,
    face: *mut GpFont,
    format: *mut GpStringFormat,
}

impl OpenFont {
    fn new(style: Style) -> Self {
        let (mut family, mut face, mut format) = (null_mut(), null_mut(), null_mut());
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
        let added = FONTS.load(Ordering::Acquire);
        unsafe {
            // Without a match in the added fonts, `family` stays empty.
            if !added.is_null() {
                GdipCreateFontFamilyFromName(style.font, added, &mut family);
            }
            if family.is_null() {
                GdipCreateFontFamilyFromName(style.font, null_mut(), &mut family);
            }
            GdipCreateFont(family, style.size, 0, UnitPixel, &mut face);
            GdipCreateStringFormat(flags, 0, &mut format);
            GdipSetStringFormatAlign(format, align);
            GdipSetStringFormatLineAlign(format, line_align);
            GdipSetStringFormatTrimming(format, StringTrimmingEllipsisCharacter);
        }
        Self {
            family,
            face,
            format,
        }
    }
}

impl Drop for OpenFont {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteStringFormat(self.format);
            GdipDeleteFont(self.face);
            GdipDeleteFontFamily(self.family);
        }
    }
}

/// Makes font files usable by name without installing them.
pub fn add_fonts(files: &[&'static [u8]]) {
    start();
    let mut fonts = null_mut();
    unsafe {
        GdipNewPrivateFontCollection(&mut fonts);
        for file in files {
            GdipPrivateAddMemoryFont(fonts, file.as_ptr().cast(), file.len() as i32);
        }
    }
    FONTS.store(fonts, Ordering::Release);
}

fn point((x, y): Point) -> PointF {
    PointF { X: x, Y: y }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_drawn_smaller_and_keeps_its_transparency() {
        let mut image = Canvas::new(8, 8);
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            w: 8.0,
            h: 8.0,
        };
        image.fill(whole, 0.0, 0xFF_FF_00_00);
        let mut canvas = Canvas::new(12, 12);
        let place = Rect {
            x: 4.0,
            y: 4.0,
            w: 4.0,
            h: 4.0,
        };
        canvas.image(&image, place);
        let pixels = canvas.pixels();
        assert_eq!(pixels[6 * 12 + 6], 0xFF_FF_00_00);
        assert_eq!(pixels[12 + 1], 0);
        assert_eq!(pixels[10 * 12 + 10], 0);
    }
}
