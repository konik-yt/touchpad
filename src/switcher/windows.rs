//! Finds the windows that the user can switch to, takes their pictures and
//! brings one to the front.

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassNameW,
    GetForegroundWindow, GetLastActivePopup, GetShellWindow, GetWindow, GetWindowLongW,
    GetWindowPlacement, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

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
    list_excluding(Some(std::process::id()))
}

/// The window in front, if it is one that `list` returns.
pub fn in_front(windows: &[Window]) -> Option<usize> {
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() {
        return None;
    }
    let index_of = |target: HWND| windows.iter().position(|w| w.hwnd() == target);
    if let Some(i) = index_of(front) {
        return Some(i);
    }
    // A child window such as a CoreWindow sits inside its top-level frame.
    let root = unsafe { GetAncestor(front, GA_ROOT) };
    if !root.is_invalid()
        && root != front
        && let Some(i) = index_of(root)
    {
        return Some(i);
    }
    // Walk the owner chain for popups and dialogs owned by a listed window.
    let mut current = if !root.is_invalid() { root } else { front };
    for _ in 0..64 {
        let Ok(owner) = (unsafe { GetWindow(current, GW_OWNER) }) else {
            break;
        };
        if owner.is_invalid() || owner == current {
            break;
        }
        if let Some(i) = index_of(owner) {
            return Some(i);
        }
        current = owner;
    }
    let root_owner = unsafe { GetAncestor(front, GA_ROOTOWNER) };
    if !root_owner.is_invalid() {
        if let Some(i) = index_of(root_owner) {
            return Some(i);
        }
        let representative = alt_tab_representative(root_owner);
        if let Some(i) = index_of(representative) {
            return Some(i);
        }
    }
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

struct EnumState {
    exclude_pid: Option<u32>,
    shell: HWND,
    windows: Vec<Window>,
}

fn list_excluding(exclude_pid: Option<u32>) -> Vec<Window> {
    let mut state = EnumState {
        exclude_pid,
        shell: unsafe { GetShellWindow() },
        windows: Vec::new(),
    };
    let _ = unsafe { EnumWindows(Some(collect_window), LPARAM(&raw mut state as isize)) };
    state.windows
}

unsafe extern "system" fn collect_window(hwnd: HWND, param: LPARAM) -> BOOL {
    let state = unsafe { &mut *(param.0 as *mut EnumState) };
    // Fast rejection before querying DWM or window text.
    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
    if !visible {
        return true.into();
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let own_process = state.exclude_pid.is_some_and(|own| pid == own);
    if own_process {
        return true.into();
    }
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return true.into();
    }
    let shell_window = hwnd == state.shell || is_shell_class(&class_name(hwnd));
    if shell_window {
        return true.into();
    }
    let cloaked = is_cloaked(hwnd);
    if cloaked {
        return true.into();
    }
    let Some(title) = window_title(hwnd) else {
        return true.into();
    };
    let chain_representative = alt_tab_representative(hwnd) == hwnd;
    let flags = WindowFlags {
        visible,
        cloaked,
        has_title: true,
        ex_style,
        own_process,
        shell_window,
        chain_representative,
    };
    if !counts_as_alt_tab(flags) {
        return true.into();
    }
    let minimized = unsafe { IsIconic(hwnd) }.as_bool();
    let frame = window_frame(hwnd, minimized);
    state.windows.push(Window {
        handle: hwnd.0 as isize,
        title,
        frame,
        minimized,
    });
    true.into()
}

#[derive(Debug, Clone, Copy)]
struct WindowFlags {
    visible: bool,
    cloaked: bool,
    has_title: bool,
    ex_style: u32,
    own_process: bool,
    shell_window: bool,
    chain_representative: bool,
}

/// Whether a window with these properties appears in Alt+Tab.
fn counts_as_alt_tab(flags: WindowFlags) -> bool {
    if !flags.visible
        || flags.cloaked
        || !flags.has_title
        || flags.own_process
        || flags.shell_window
    {
        return false;
    }
    if flags.ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return false;
    }
    if flags.ex_style & WS_EX_APPWINDOW.0 != 0 {
        return true;
    }
    if flags.ex_style & WS_EX_NOACTIVATE.0 != 0 {
        return false;
    }
    flags.chain_representative
}

fn is_shell_class(name: &str) -> bool {
    matches!(
        name,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let _ = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    cloaked != 0
}

/// Reads the title without hanging on other processes. Windows reads titles of
/// other processes from kernel memory instead of sending `WM_GETTEXT`.
fn window_title(hwnd: HWND) -> Option<String> {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize + 1];
    let read = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if read <= 0 {
        return None;
    }
    let title = String::from_utf16_lossy(&buf[..read as usize]);
    (!title.is_empty()).then_some(title)
}

/// Walks from the root owner through active popups to the visible window that
/// represents this owner chain in Alt+Tab.
fn alt_tab_representative(hwnd: HWND) -> HWND {
    let root = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
    let mut walk = HWND::default();
    let mut next = if root.is_invalid() { hwnd } else { root };
    for _ in 0..64 {
        if next == walk || next.is_invalid() {
            break;
        }
        walk = next;
        next = unsafe { GetLastActivePopup(walk) };
        if unsafe { IsWindowVisible(next) }.as_bool() {
            return next;
        }
    }
    if !root.is_invalid() && unsafe { IsWindowVisible(root) }.as_bool() {
        root
    } else {
        walk
    }
}

fn window_frame(hwnd: HWND, minimized: bool) -> RECT {
    if minimized {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if unsafe { GetWindowPlacement(hwnd, &mut placement) }.is_ok() {
            let normal = placement.rcNormalPosition;
            let restore_maximized = placement.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0;
            let monitor = unsafe { MonitorFromRect(&normal, MONITOR_DEFAULTTONEAREST) };
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
                return restored_frame(normal, info.rcMonitor, info.rcWork, restore_maximized);
            }
            return normal;
        }
    }
    let mut rect = RECT::default();
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        )
    };
    if ok.is_ok() {
        return rect;
    }
    let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
    rect
}

/// Converts a minimized window's `rcNormalPosition` from workspace coordinates
/// into screen pixels, or uses the work area if it restores maximized.
fn restored_frame(normal: RECT, monitor: RECT, work: RECT, restore_maximized: bool) -> RECT {
    if restore_maximized {
        return work;
    }
    let dx = work.left - monitor.left;
    let dy = work.top - monitor.top;
    RECT {
        left: normal.left + dx,
        top: normal.top + dy,
        right: normal.right + dx,
        bottom: normal.bottom + dy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_flags() -> WindowFlags {
        WindowFlags {
            visible: true,
            cloaked: false,
            has_title: true,
            ex_style: 0,
            own_process: false,
            shell_window: false,
            chain_representative: true,
        }
    }

    #[test]
    fn alt_tab_filter_checks_visibility_styles_and_owner_chain() {
        let base = base_flags();
        assert!(counts_as_alt_tab(base));

        assert!(!counts_as_alt_tab(WindowFlags {
            visible: false,
            ..base
        }));
        assert!(!counts_as_alt_tab(WindowFlags {
            cloaked: true,
            ..base
        }));
        assert!(!counts_as_alt_tab(WindowFlags {
            has_title: false,
            ..base
        }));
        assert!(!counts_as_alt_tab(WindowFlags {
            own_process: true,
            ..base
        }));
        assert!(!counts_as_alt_tab(WindowFlags {
            shell_window: true,
            ..base
        }));
        assert!(!counts_as_alt_tab(WindowFlags {
            chain_representative: false,
            ..base
        }));

        // Tool windows never count, even with WS_EX_APPWINDOW.
        assert!(!counts_as_alt_tab(WindowFlags {
            ex_style: WS_EX_TOOLWINDOW.0,
            ..base
        }));
        assert!(!counts_as_alt_tab(WindowFlags {
            ex_style: WS_EX_TOOLWINDOW.0 | WS_EX_APPWINDOW.0,
            ..base
        }));

        // WS_EX_NOACTIVATE is excluded unless WS_EX_APPWINDOW is also set.
        assert!(!counts_as_alt_tab(WindowFlags {
            ex_style: WS_EX_NOACTIVATE.0,
            ..base
        }));
        assert!(counts_as_alt_tab(WindowFlags {
            ex_style: WS_EX_NOACTIVATE.0 | WS_EX_APPWINDOW.0,
            ..base
        }));

        // WS_EX_APPWINDOW always counts, even when owned by another window.
        assert!(counts_as_alt_tab(WindowFlags {
            ex_style: WS_EX_APPWINDOW.0,
            chain_representative: false,
            ..base
        }));
    }

    #[test]
    fn shell_classes_are_left_out() {
        assert!(is_shell_class("Progman"));
        assert!(is_shell_class("WorkerW"));
        assert!(is_shell_class("Shell_TrayWnd"));
        assert!(is_shell_class("Shell_SecondaryTrayWnd"));
        assert!(!is_shell_class("CabinetWClass"));
        assert!(!is_shell_class("Chrome_WidgetWin_1"));
    }

    #[test]
    fn restored_frame_shifts_workspace_coordinates_and_handles_maximized() {
        // A monitor with a 48-pixel taskbar at the top and a 60-pixel bar on the left.
        let monitor = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };
        let work = RECT {
            left: 1980,
            top: 48,
            right: 3840,
            bottom: 1080,
        };
        let normal = RECT {
            left: 2000,
            top: 100,
            right: 2800,
            bottom: 700,
        };
        let shifted = restored_frame(normal, monitor, work, false);
        assert_eq!(shifted.left, 2060);
        assert_eq!(shifted.top, 148);
        assert_eq!(shifted.right, 2860);
        assert_eq!(shifted.bottom, 748);

        let maximized = restored_frame(normal, monitor, work, true);
        assert_eq!(maximized.left, work.left);
        assert_eq!(maximized.top, work.top);
        assert_eq!(maximized.right, work.right);
        assert_eq!(maximized.bottom, work.bottom);
    }
}
