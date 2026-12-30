//! Takes the picture of the screen that lies blurred behind the deck, and knows
//! when it may no longer be shown.
//!
//! Windows leaves a window that blocks capture out of such a picture. One that
//! starts to block it later can still be in it, so the picture then goes.

use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    COLORONCOLOR, GetDC, ReleaseDC, SRCCOPY, SetStretchBltMode, StretchBlt,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowRect, IsIconic};
use windows::core::BOOL;

use super::render::Blurred;
use super::windows::{self as open, Dib};
use crate::foreground::is_shown;

/// A window, and the process and thread that own it.
type Seen = (isize, (u32, u32));

pub struct Backdrop {
    pub picture: Blurred,
    pub shown: Shown,
}

/// The windows that the picture may show.
pub struct Shown(Vec<Seen>);

/// A picture that a thread takes.
pub struct Coming {
    pub area: RECT,
    pub taken: Instant,
    pub backdrop: Receiver<Option<Backdrop>>,
}

impl Coming {
    /// Starts to take a picture of a screen. It takes about 25 ms.
    pub fn take(area: RECT) -> Self {
        let (sender, backdrop) = mpsc::channel();
        thread::spawn(move || sender.send(Backdrop::take(area)));
        Self {
            area,
            taken: Instant::now(),
            backdrop,
        }
    }
}

impl Backdrop {
    fn take(area: RECT) -> Option<Self> {
        let before = on_screen(area);
        let copy = copy(area)?;
        let shown = Shown::new(before, on_screen(area), open::can_capture)?;
        let picture = Blurred::new(copy.size, copy.pixels())?;
        Some(Self { picture, shown })
    }
}

impl Shown {
    /// From the windows on the screen before and after the picture was taken, each
    /// with whether it blocked capture then. `None` if one of them started to
    /// block it meanwhile.
    fn new(
        before: Vec<(Seen, bool)>,
        after: Vec<(Seen, bool)>,
        can_capture: impl Fn(isize) -> bool,
    ) -> Option<Self> {
        let blocked = |list: &[(Seen, bool)], seen: &Seen| list.contains(&(*seen, true));
        if after
            .iter()
            .any(|(seen, blocks)| *blocks && !blocked(&before, seen))
        {
            return None;
        }
        let mut seen: Vec<Seen> = [before, after]
            .concat()
            .into_iter()
            .filter(|(_, blocks)| !blocks)
            .map(|(seen, _)| seen)
            .collect();
        seen.sort_unstable();
        seen.dedup();
        let shown = Self(seen);
        shown.is_allowed(can_capture, open::owner).then_some(shown)
    }

    /// Whether no window in the picture blocks capture now. One that has closed
    /// changes nothing.
    fn is_allowed(
        &self,
        can_capture: impl Fn(isize) -> bool,
        owner: impl Fn(isize) -> Option<(u32, u32)>,
    ) -> bool {
        self.0
            .iter()
            .all(|&(window, of)| can_capture(window) || owner(window) != Some(of))
    }

    pub fn is_still_allowed(&self) -> bool {
        self.is_allowed(open::can_capture, open::owner)
    }
}

/// A small copy of the screen, for the blur. It takes single pixels instead of
/// averages, which is twice as fast, and the blur hides the difference.
fn copy(area: RECT) -> Option<Dib> {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    let size = Blurred::copy_size((width.max(1) as u32, height.max(1) as u32));
    let copy = Dib::new(size.0, size.1)?;
    unsafe {
        let screen = GetDC(None);
        SetStretchBltMode(copy.dc, COLORONCOLOR);
        let (small_w, small_h) = (size.0 as i32, size.1 as i32);
        let (x, y) = (area.left, area.top);
        let from = Some(screen);
        let copied = StretchBlt(
            copy.dc, 0, 0, small_w, small_h, from, x, y, width, height, SRCCOPY,
        );
        ReleaseDC(None, screen);
        copied.as_bool().then_some(copy)
    }
}

/// The windows on a screen, also those that Alt+Tab leaves out, and whether each
/// blocks capture.
fn on_screen(area: RECT) -> Vec<(Seen, bool)> {
    let mut found = (area, Vec::new());
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut found as isize)) };
    found.1
}

unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
    let (area, list) = unsafe { &mut *(found.0 as *mut (RECT, Vec<(Seen, bool)>)) };
    let mut frame = RECT::default();
    let handle = window.0 as isize;
    if is_shown(window)
        && !unsafe { IsIconic(window) }.as_bool()
        && unsafe { GetWindowRect(window, &mut frame) }.is_ok()
        && overlap(frame, *area)
        && let Some(owner) = open::owner(handle)
    {
        list.push(((handle, owner), !open::can_capture(handle)));
    }
    true.into()
}

fn overlap(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: (u32, u32) = (1, 2);

    fn windows(list: &[(isize, bool)]) -> Vec<(Seen, bool)> {
        list.iter()
            .map(|&(window, blocks)| ((window, OWNER), blocks))
            .collect()
    }

    #[test]
    fn the_picture_goes_once_a_window_in_it_blocks_capture() {
        let list = windows(&[(1, false), (2, true), (3, false)]);
        // The second blocked capture all the time, so it is not in the picture.
        let shown = Shown::new(list.clone(), list, |window| window != 2).unwrap();
        let owner = |_| Some(OWNER);
        assert!(shown.is_allowed(|window| window != 2, owner));
        assert!(!shown.is_allowed(|window| window != 3, owner));
        // A closed window cannot be asked, and neither can one whose handle
        // belongs to another now.
        assert!(shown.is_allowed(
            |window| window != 3,
            |window| { (window != 3).then_some(OWNER) }
        ));
        assert!(shown.is_allowed(|window| window != 3, |_| Some((8, 9))));
    }

    #[test]
    fn no_picture_is_used_if_a_window_blocked_capture_while_it_was_taken() {
        let before = windows(&[(1, false), (2, false)]);
        let after = windows(&[(1, false), (2, true)]);
        assert!(Shown::new(before.clone(), after, |_| true).is_none());
        // It is new, so it may have been open to capture for a moment.
        let after = windows(&[(1, false), (2, false), (3, true)]);
        assert!(Shown::new(before.clone(), after, |_| true).is_none());
        // One that has left the screen again, or has just come, counts as well.
        let after = windows(&[(2, false), (4, false)]);
        let shown = Shown::new(before, after, |_| true).unwrap();
        assert_eq!(
            shown.0.iter().map(|seen| seen.0).collect::<Vec<_>>(),
            [1, 2, 4]
        );
    }

    #[test]
    fn windows_beside_the_screen_do_not_count() {
        let rect = |left, right| RECT {
            left,
            top: 0,
            right,
            bottom: 10,
        };
        assert!(overlap(rect(0, 11), rect(10, 20)));
        assert!(!overlap(rect(0, 10), rect(10, 20)));
    }
}
