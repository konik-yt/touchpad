//! Takes the picture of the screen that lies blurred behind the deck, and knows
//! when it may no longer be shown.
//!
//! Windows leaves a window that blocks capture out of such a picture. One that
//! starts to block it later can still be in it, so the picture then goes. So it
//! does if Windows does not say whether an open window blocks it.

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
use super::windows::{self as open, Capture, Dib};
use crate::foreground::is_shown;

/// The process and the thread that own a window.
type Owner = (u32, u32);
/// A window and its owner.
type Seen = (isize, Owner);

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
        let shown = Shown::new(before, on_screen(area), open::capture, open::owner)?;
        let picture = Blurred::new(copy.size, copy.pixels())?;
        Some(Self { picture, shown })
    }
}

impl Shown {
    /// From the windows on the screen before and after the picture was taken, each
    /// with what it said about capture then. `None` if one of them started to
    /// block it meanwhile, or is open and does not say.
    fn new(
        before: Vec<(Seen, Capture)>,
        after: Vec<(Seen, Capture)>,
        capture: impl Fn(isize) -> Capture,
        owner: impl Fn(isize) -> Option<Owner>,
    ) -> Option<Self> {
        let blocked_before = |seen: &Seen| before.contains(&(*seen, Capture::Blocked));
        let mut shown = Vec::new();
        for (seen, said) in before.iter().chain(&after) {
            match said {
                Capture::Allowed => shown.push(*seen),
                // Only one that blocked it all the time is surely not in there.
                Capture::Blocked if blocked_before(seen) => {}
                Capture::Blocked => return None,
                Capture::Unreadable if is_open(*seen, &owner) => return None,
                // It closed while it was asked.
                Capture::Unreadable => {}
            }
        }
        shown.sort_unstable();
        shown.dedup();
        let shown = Self(shown);
        shown.is_allowed(capture, owner).then_some(shown)
    }

    /// Whether every window in the picture surely allows capture now. One that
    /// has closed changes nothing.
    fn is_allowed(
        &self,
        capture: impl Fn(isize) -> Capture,
        owner: impl Fn(isize) -> Option<Owner>,
    ) -> bool {
        self.0
            .iter()
            .all(|&seen| capture(seen.0) == Capture::Allowed || !is_open(seen, &owner))
    }

    pub fn is_still_allowed(&self) -> bool {
        self.is_allowed(open::capture, open::owner)
    }
}

/// Whether a window is still there, and not another one with its handle.
fn is_open((window, of): Seen, owner: impl Fn(isize) -> Option<Owner>) -> bool {
    owner(window) == Some(of)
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

/// The windows on a screen, also those that Alt+Tab leaves out, and what each says
/// about capture.
fn on_screen(area: RECT) -> Vec<(Seen, Capture)> {
    let mut found = (area, Vec::new());
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut found as isize)) };
    found.1
}

unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
    let (area, list) = unsafe { &mut *(found.0 as *mut (RECT, Vec<(Seen, Capture)>)) };
    let mut frame = RECT::default();
    let handle = window.0 as isize;
    if is_shown(window)
        && !unsafe { IsIconic(window) }.as_bool()
        && unsafe { GetWindowRect(window, &mut frame) }.is_ok()
        && overlap(frame, *area)
        && let Some(owner) = open::owner(handle)
    {
        list.push(((handle, owner), open::capture(handle)));
    }
    true.into()
}

fn overlap(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

#[cfg(test)]
mod tests {
    use super::*;
    use Capture::{Allowed, Blocked, Unreadable};

    const OWNER: Owner = (1, 2);

    fn windows(list: &[(isize, Capture)]) -> Vec<(Seen, Capture)> {
        list.iter()
            .map(|&(window, said)| ((window, OWNER), said))
            .collect()
    }

    /// Every window but one allows capture.
    fn all_but(other: isize, says: Capture) -> impl Fn(isize) -> Capture {
        move |window| if window == other { says } else { Allowed }
    }

    /// Every window but one is open.
    fn closed(gone: isize) -> impl Fn(isize) -> Option<Owner> {
        move |window| (window != gone).then_some(OWNER)
    }

    const ALL_OPEN: fn(isize) -> Option<Owner> = |_| Some(OWNER);

    #[test]
    fn the_picture_goes_once_a_window_in_it_blocks_capture() {
        let list = windows(&[(1, Allowed), (2, Blocked), (3, Allowed)]);
        // The second blocked capture all the time, so it is not in the picture.
        let shown = Shown::new(list.clone(), list, all_but(2, Blocked), ALL_OPEN).unwrap();
        assert!(shown.is_allowed(all_but(2, Blocked), ALL_OPEN));
        for says in [Blocked, Unreadable] {
            assert!(!shown.is_allowed(all_but(3, says), ALL_OPEN));
            // A closed window cannot be asked, and neither can one whose handle
            // belongs to another now.
            assert!(shown.is_allowed(all_but(3, says), closed(3)));
            assert!(shown.is_allowed(all_but(3, says), |_| Some((8, 9))));
        }
    }

    #[test]
    fn no_picture_is_used_if_a_window_blocked_capture_while_it_was_taken() {
        let allow = |_| Allowed;
        let before = windows(&[(1, Allowed), (2, Allowed)]);
        let after = windows(&[(1, Allowed), (2, Blocked)]);
        assert!(Shown::new(before.clone(), after, allow, ALL_OPEN).is_none());
        // It is new, so it may have been open to capture for a moment.
        let after = windows(&[(1, Allowed), (2, Allowed), (3, Blocked)]);
        assert!(Shown::new(before.clone(), after, allow, ALL_OPEN).is_none());
        // It started right after the last look.
        for says in [Blocked, Unreadable] {
            let new = |owner: &dyn Fn(isize) -> Option<Owner>| {
                Shown::new(before.clone(), before.clone(), all_but(2, says), owner)
            };
            assert!(new(&ALL_OPEN).is_none());
            assert!(new(&closed(2)).is_some());
        }
        // One that has left the screen again, or has just come, counts as well.
        let after = windows(&[(2, Allowed), (4, Allowed)]);
        let shown = Shown::new(before, after, allow, ALL_OPEN).unwrap();
        assert_eq!(
            shown.0.iter().map(|seen| seen.0).collect::<Vec<_>>(),
            [1, 2, 4]
        );
    }

    #[test]
    fn no_picture_is_used_if_an_open_window_does_not_say_whether_it_blocks_capture() {
        let allow = |_| Allowed;
        let known = windows(&[(1, Allowed)]);
        let unknown = windows(&[(1, Allowed), (2, Unreadable)]);
        for (before, after) in [
            (unknown.clone(), unknown.clone()),
            (unknown.clone(), known.clone()),
            (known, unknown),
        ] {
            let new = |owner: &dyn Fn(isize) -> Option<Owner>| {
                Shown::new(before.clone(), after.clone(), allow, owner)
            };
            assert!(new(&ALL_OPEN).is_none());
            // It closed meanwhile, so there is nothing to protect.
            assert!(new(&closed(2)).is_some());
        }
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
