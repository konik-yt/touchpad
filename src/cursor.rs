//! Mouse hooks. One holds the cursor still during a slide, and one keeps the
//! clicks of taps from Windows.

use std::cell::RefCell;
use std::time::Instant;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HC_ACTION, HHOOK, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
};
use windows::core::Result;

use crate::tap::{Button, Taps};

thread_local! {
    /// The touches of every pad. The hook runs on the thread that installed it,
    /// from its message loop, so it shares them with the app.
    static TAPS: RefCell<Taps> = const { RefCell::new(Taps::new()) };
}

/// Runs `with` on the taps of this thread. It must not call Windows, which could
/// run the hook while the taps are borrowed.
pub fn with_taps<T>(with: impl FnOnce(&mut Taps) -> T) -> T {
    TAPS.with_borrow_mut(with)
}

/// Keeps the clicks that belong to taps from Windows until it is dropped. The
/// thread that creates this must keep running a message loop.
pub struct ClickBlock(HHOOK);

impl ClickBlock {
    pub fn start() -> Result<Self> {
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(block_clicks), None, 0) }.map(Self)
    }
}

impl Drop for ClickBlock {
    fn drop(&mut self) {
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

unsafe extern "system" fn block_clicks(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && is_kept(wparam.0 as u32) {
        return LRESULT(1);
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Whether the taps keep this mouse message from Windows.
fn is_kept(message: u32) -> bool {
    let (button, down) = match message {
        WM_LBUTTONDOWN => (Button::Left, true),
        WM_LBUTTONUP => (Button::Left, false),
        WM_RBUTTONDOWN => (Button::Right, true),
        WM_RBUTTONUP => (Button::Right, false),
        _ => return false,
    };
    TAPS.with(|taps| {
        // Taps that are in use leave the event alone.
        taps.try_borrow_mut().is_ok_and(|mut taps| {
            if down {
                taps.on_press(button, Instant::now())
            } else {
                taps.on_release(button)
            }
        })
    })
}

/// Discards mouse movement until it is dropped. Windows also removes the hook
/// when the process exits, so a crash cannot leave the cursor stuck.
///
/// The thread that creates this must keep running a message loop.
pub struct Freeze(HHOOK);

impl Freeze {
    pub fn start() -> Result<Self> {
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(discard_movement), None, 0) }.map(Self)
    }
}

impl Drop for Freeze {
    fn drop(&mut self) {
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

unsafe extern "system" fn discard_movement(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wparam.0 as u32 == WM_MOUSEMOVE {
        return LRESULT(1);
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
