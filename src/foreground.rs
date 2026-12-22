//! Finds the programs that own the windows on screen.

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PWSTR};

/// The program in front, as a file name such as `chrome.exe`.
pub fn program() -> Option<String> {
    owner(unsafe { GetForegroundWindow() })
}

/// Every program with a window that the user can switch to, in order of name.
pub fn open_programs() -> Vec<String> {
    let mut windows: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut windows as isize)) };
    let mut programs: Vec<_> = windows.into_iter().filter_map(owner).collect();
    programs.sort_by_key(|name| name.to_lowercase());
    programs.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    programs
}

unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
    unsafe {
        let tool = GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        // Windows hides the windows of suspended apps this way.
        let mut cloaked = 0u32;
        let value = (&raw mut cloaked).cast();
        let size = size_of::<u32>() as u32;
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, value, size);
        let visible = IsWindowVisible(window).as_bool() && cloaked == 0;
        if visible && !tool && GetWindowTextLengthW(window) > 0 {
            (*(list.0 as *mut Vec<HWND>)).push(window);
        }
    }
    true.into()
}

fn owner(window: HWND) -> Option<String> {
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    unsafe {
        let mut id = 0;
        GetWindowThreadProcessId(window, Some(&mut id));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(process);
        result.ok()?;
    }
    let path = String::from_utf16_lossy(&path[..length as usize]);
    path.rsplit('\\').next().map(str::to_string)
}
