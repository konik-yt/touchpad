//! Finds the windows that the user can switch to, takes their pictures and
//! brings one to the front.

use windows::Win32::Foundation::{HWND, RECT};

use super::Picture;

#[derive(Debug, Clone)]
pub struct Window {
    /// The `HWND` as a number, so other threads can use it.
    pub handle: isize,
    pub title: String,
    /// The visible frame in screen pixels, without the invisible borders. For a
    /// minimized window, the frame it will have again.
    pub frame: RECT,
    pub minimized: bool,
}

impl Window {
    pub fn hwnd(&self) -> HWND {
        HWND(self.handle as _)
    }
}

/// The windows of Alt+Tab on this virtual desktop, the most recently used first.
pub fn list() -> Vec<Window> {
    Vec::new()
}

/// The window in front, if it is one that `list` returns.
pub fn in_front(_windows: &[Window]) -> Option<usize> {
    None
}

/// A picture of the visible frame, made smaller to fit into `limit` if needed.
/// `None` if the window is minimized, hangs, protects its content or is empty.
pub fn picture(_window: &Window, _limit: (u32, u32)) -> Option<Picture> {
    None
}

/// The icon of the window, or of its program, about `size` pixels wide.
pub fn icon(_window: &Window, _size: u32) -> Option<Picture> {
    None
}

/// Brings a window to the front, and opens it again if it is minimized. Returns
/// whether it is in front afterwards.
pub fn activate(_window: &Window) -> bool {
    false
}
