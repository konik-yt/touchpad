//! Pictures of a window from the thumbnail that the desktop window manager has of
//! it, which is what Alt+Tab shows. It draws the thumbnail into a window of this
//! app that lies outside of every screen, and that window gives the picture.
//!
//! The program of the pictured window has no part in this, so one that hangs does
//! not matter. A minimized window still has the thumbnail of what was in it. The
//! manager also makes the picture smaller, so it takes about 8 ms where a copy of
//! the whole window takes 20 to 50 ms.

use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE,
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, HWND_BOTTOM, LWA_ALPHA, MSG, PM_NOREMOVE, PeekMessageW, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowPos,
};
use windows::core::w;

use super::overlay::{create_window, on_message};
use super::windows::{Ddb, Dib, fit, print_window};

/// Left of and above every screen.
const OUTSIDE: i32 = -20_000;
/// The manager mixes only four pixels of the window for each one that it draws.
/// If a picture is smaller than the window by more than this, it is drawn larger
/// and the rest is averaged, so text does not turn into noise.
const MOST_SHRINK: f64 = 2.5;

/// The thumbnail of one window. Use it only on the thread that made it.
pub struct Thumbnail {
    own: HWND,
    id: isize,
    /// The size of the visible frame of the window.
    source: (u32, u32),
    /// The size of the thumbnail and of its pictures.
    drawn: (u32, u32),
    size: (u32, u32),
    bitmap: Ddb,
}

impl Thumbnail {
    /// Pictures from it fit into `limit`. `None` if the window is gone or empty.
    pub fn new(window: HWND, limit: (u32, u32)) -> Option<Self> {
        let own = Own(create_window(w!("TouchpadPicture"), Some(on_message)).ok()?);
        let registered = unsafe { DwmRegisterThumbnail(own.0, window) }.ok()?;
        let id = Registered(registered);
        let source = source_size(id.0)?;
        let size = fit(source, limit);
        let drawn = drawn_size(source, size);
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION,
            rcDestination: RECT {
                left: 0,
                top: 0,
                right: drawn.0 as i32,
                bottom: drawn.1 as i32,
            },
            fVisible: true.into(),
            ..Default::default()
        };
        unsafe {
            SetLayeredWindowAttributes(own.0, COLORREF(0), 255, LWA_ALPHA).ok()?;
            DwmUpdateThumbnailProperties(id.0, &properties).ok()?;
            SetWindowPos(
                own.0,
                Some(HWND_BOTTOM),
                OUTSIDE,
                OUTSIDE,
                drawn.0 as i32,
                drawn.1 as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .ok()?;
        }
        let bitmap = Ddb::new(drawn.0, drawn.1)?;
        let thumbnail = Self {
            own: own.0,
            id: id.0,
            source,
            drawn,
            size,
            bitmap,
        };
        // From here on, `drop` cleans up.
        std::mem::forget((own, id));
        Some(thumbnail)
    }

    /// Whether the window still has the size that it had at first.
    pub fn fits(&self) -> bool {
        source_size(self.id) == Some(self.source)
    }

    /// What is in the window now.
    pub fn picture(&self) -> Option<Dib> {
        if !print_window(self.own, &self.bitmap) {
            return None;
        }
        let picture = Dib::new(self.size.0, self.size.1)?;
        let all = RECT {
            right: self.drawn.0 as i32,
            bottom: self.drawn.1 as i32,
            ..Default::default()
        };
        picture.copy(&self.bitmap, all)?;
        Some(picture)
    }

    /// Answers what other programs sent to all windows. A thread that keeps a
    /// thumbnail and does not call this would make them wait.
    pub fn answer(&self) {
        let _ = unsafe { PeekMessageW(&mut MSG::default(), Some(self.own), 0, 0, PM_NOREMOVE) };
    }
}

impl Drop for Thumbnail {
    fn drop(&mut self) {
        drop((Registered(self.id), Own(self.own)));
    }
}

struct Own(HWND);

impl Drop for Own {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct Registered(isize);

impl Drop for Registered {
    fn drop(&mut self) {
        let _ = unsafe { DwmUnregisterThumbnail(self.0) };
    }
}

fn source_size(id: isize) -> Option<(u32, u32)> {
    let size = unsafe { DwmQueryThumbnailSourceSize(id) }.ok()?;
    (size.cx > 0 && size.cy > 0).then_some((size.cx as u32, size.cy as u32))
}

/// How large the thumbnail is for a picture of `size`.
fn drawn_size(source: (u32, u32), size: (u32, u32)) -> (u32, u32) {
    let mut drawn = size;
    while f64::from(source.0) > f64::from(drawn.0) * MOST_SHRINK
        || f64::from(source.1) > f64::from(drawn.1) * MOST_SHRINK
    {
        drawn = (drawn.0 * 2, drawn.1 * 2);
    }
    (drawn.0.min(source.0), drawn.1.min(source.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_picture_comes_from_a_larger_thumbnail() {
        assert_eq!(drawn_size((2560, 1600), (1178, 736)), (1178, 736));
        assert_eq!(drawn_size((2560, 1600), (294, 184)), (1176, 736));
        assert_eq!(drawn_size((800, 600), (800, 600)), (800, 600));
        // Never larger than the window.
        assert_eq!(drawn_size((1000, 3), (300, 1)), (600, 2));
        assert_eq!(drawn_size((10_000, 1), (500, 1)), (4000, 1));
    }

    #[test]
    fn a_window_that_is_gone_has_no_thumbnail() {
        assert!(Thumbnail::new(HWND::default(), (100, 100)).is_none());
    }
}
