//! Holds the cursor still during a slide.

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HC_ACTION, HHOOK, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL,
    WM_MOUSEMOVE,
};
use windows::core::Result;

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
