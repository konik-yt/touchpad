//! The surface that receives each rendered band: a DWM alpha-blended overlay
//! window via banded `BitBlt`, or an in-memory buffer for tests.

use std::ptr::null_mut;
use std::slice;

use windows::Win32::Foundation::{COLORREF, E_FAIL, HWND};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, GdiFlush, GetDC, HBITMAP, HDC, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{LWA_ALPHA, SetLayeredWindowAttributes};
use windows::core::{Owned, Result};

#[cfg(test)]
use crate::switcher::Picture;

/// Maximum rows rendered per band. Keeps the scratch DIB under 2 MB at 2560 px
/// wide while reducing band synchronization overhead.
pub const BAND_ROWS: u32 = 192;

#[repr(C)]
struct Margins {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmExtendFrameIntoClientArea(hwnd: HWND, margins: *const Margins) -> i32;
    fn DwmFlush() -> i32;
}

pub struct Screen {
    size: (u32, u32),
    place: Place,
}

enum Place {
    Memory(Vec<u32>),
    Window(Overlay),
}

struct Overlay {
    window: HWND,
    band_dc: HDC,
    /// Freed after `Drop` deletes `band_dc`.
    _band_bitmap: Owned<HBITMAP>,
    band_pixels: *mut u32,
    band_rows: u32,
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = unsafe { DeleteDC(self.band_dc) };
    }
}

impl Overlay {
    fn new(window: HWND, (width, height): (u32, u32)) -> Result<Self> {
        let width = width.max(1);
        let height = height.max(1);
        let band_rows = height.min(BAND_ROWS);
        let margins = Margins {
            left: -1,
            right: -1,
            top: -1,
            bottom: -1,
        };
        unsafe {
            SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA)?;
            let _ = DwmExtendFrameIntoClientArea(window, &margins);
        }
        let (band_dc, band_bitmap, band_pixels) = create_dib(width, band_rows)?;
        Ok(Self {
            window,
            band_dc,
            _band_bitmap: band_bitmap,
            band_pixels,
            band_rows,
        })
    }

    fn resize(&mut self, (width, height): (u32, u32)) -> Result<()> {
        let width = width.max(1);
        let height = height.max(1);
        let band_rows = height.min(BAND_ROWS);
        let (band_dc, band_bitmap, band_pixels) = create_dib(width, band_rows)?;
        let old_dc = std::mem::replace(&mut self.band_dc, band_dc);
        let _ = unsafe { DeleteDC(old_dc) };
        self._band_bitmap = band_bitmap;
        self.band_pixels = band_pixels;
        self.band_rows = band_rows;
        Ok(())
    }
}

fn create_dib(width: u32, height: u32) -> Result<(HDC, Owned<HBITMAP>, *mut u32)> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Top-down so row 0 is the top scanline.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut memory = null_mut();
    unsafe {
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut memory, None, 0)?;
        let bitmap = Owned::new(bitmap);
        let dc = CreateCompatibleDC(None);
        if memory.is_null() || dc.is_invalid() {
            if !dc.is_invalid() {
                let _ = DeleteDC(dc);
            }
            return Err(E_FAIL.into());
        }
        SelectObject(dc, (*bitmap).into());
        Ok((dc, bitmap, memory.cast()))
    }
}

impl Screen {
    pub fn new(window: Option<HWND>, size: (u32, u32)) -> Result<Self> {
        let size = (size.0.max(1), size.1.max(1));
        let place = match window {
            Some(window) => Place::Window(Overlay::new(window, size)?),
            None => Place::Memory(vec![0u32; size.0 as usize * size.1 as usize]),
        };
        Ok(Self { size, place })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        let size = (size.0.max(1), size.1.max(1));
        if self.size == size {
            return Ok(());
        }
        match &mut self.place {
            Place::Memory(pixels) => pixels.resize(size.0 as usize * size.1 as usize, 0),
            Place::Window(overlay) => overlay.resize(size)?,
        }
        self.size = size;
        Ok(())
    }

    /// Waits for the next DWM composition refresh.
    pub fn wait(&self) {
        if matches!(self.place, Place::Window(_)) {
            unsafe {
                let _ = DwmFlush();
            }
        }
    }

    /// Renders the screen band by band and presents each band immediately.
    pub fn render_bands(&mut self, mut render: impl FnMut(&mut [u32], u32, u32)) -> Result<()> {
        let (width, height) = self.size;
        match &mut self.place {
            Place::Memory(pixels) => {
                let mut y = 0;
                while y < height {
                    let rows = (height - y).min(BAND_ROWS);
                    let start = (y * width) as usize;
                    let end = ((y + rows) * width) as usize;
                    render(&mut pixels[start..end], y, rows);
                    y += rows;
                }
                Ok(())
            }
            Place::Window(overlay) => unsafe {
                let wdc = GetDC(Some(overlay.window));
                if wdc.is_invalid() {
                    return Err(E_FAIL.into());
                }
                let mut y = 0;
                let mut result = Ok(());
                while y < height {
                    let rows = (height - y).min(overlay.band_rows);
                    let len = (width * rows) as usize;
                    let buf = slice::from_raw_parts_mut(overlay.band_pixels, len);
                    render(buf, y, rows);
                    if let Err(e) = BitBlt(
                        wdc,
                        0,
                        y as i32,
                        width as i32,
                        rows as i32,
                        Some(overlay.band_dc),
                        0,
                        0,
                        SRCCOPY,
                    ) {
                        result = Err(e);
                        break;
                    }
                    y += rows;
                }
                let _ = GdiFlush();
                ReleaseDC(Some(overlay.window), wdc);
                result
            },
        }
    }

    /// Copies the last frame out of memory (for unit tests).
    #[cfg(test)]
    pub fn read(&self) -> Result<Picture> {
        let (width, height) = self.size;
        let Place::Memory(pixels) = &self.place else {
            unreachable!("tests draw into memory");
        };
        Ok(Picture {
            width,
            height,
            pixels: pixels.clone(),
        })
    }
}
