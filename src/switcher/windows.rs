//! Finds the windows that the user can switch to, takes their pictures and
//! brings one to the front.

use std::ptr::null_mut;
use std::slice;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GdiFlush, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromRect, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassNameW,
    GetForegroundWindow, GetLastActivePopup, GetShellWindow, GetWindow, GetWindowDisplayAffinity,
    GetWindowLongW, GetWindowPlacement, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, WDA_NONE,
    WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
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
pub fn picture(window: &Window, limit: (u32, u32)) -> Option<Picture> {
    if limit.0 == 0 || limit.1 == 0 {
        return None;
    }
    let hwnd = window.hwnd();
    if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return None;
    }
    // Check for a hung window first so PrintWindow never stalls on it.
    if unsafe { IsHungAppWindow(hwnd) }.as_bool() {
        return None;
    }
    if window.minimized || unsafe { IsIconic(hwnd) }.as_bool() {
        return None;
    }
    let mut affinity = 0u32;
    if unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) }.is_err() || affinity != WDA_NONE.0 {
        return None;
    }

    let mut win_rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut win_rect) }.ok()?;
    let win_w = u32::try_from(win_rect.right - win_rect.left).ok()?;
    let win_h = u32::try_from(win_rect.bottom - win_rect.top).ok()?;
    if win_w == 0 || win_h == 0 {
        return None;
    }

    // Read the current visible frame so the crop matches this PrintWindow size.
    let mut visible = win_rect;
    let _ = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut visible).cast(),
            size_of::<RECT>() as u32,
        )
    };
    let crop = crop_rect(win_rect, visible)?;

    let dib = Dib::new(win_w, win_h)?;
    // PW_RENDERFULLCONTENT (2) asks DWM to include DirectComposition content.
    const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
    if !unsafe { PrintWindow(hwnd, dib.dc(), PW_RENDERFULLCONTENT) }.as_bool() {
        return None;
    }
    let _ = unsafe { GdiFlush() };

    crop_and_shrink_opaque(dib.pixels(), win_w, crop, limit)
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

/// A 32-bit top-down DIB selected into a memory DC. All GDI handles are freed
/// when this value is dropped.
struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut u32,
    len: usize,
}

impl Dib {
    fn new(width: u32, height: u32) -> Option<Self> {
        let w = i32::try_from(width).ok()?;
        let h = i32::try_from(height).ok()?;
        if w <= 0 || h <= 0 {
            return None;
        }
        let len = (width as usize).checked_mul(height as usize)?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Negative height puts the first row at the top.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let mut memory = null_mut();
            let bitmap =
                CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut memory, None, 0).ok()?;
            if memory.is_null() {
                let _ = DeleteObject(bitmap.into());
                return None;
            }
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                return None;
            }
            let previous = SelectObject(dc, bitmap.into());
            if previous.is_invalid() {
                let _ = DeleteDC(dc);
                let _ = DeleteObject(bitmap.into());
                return None;
            }
            Some(Self {
                dc,
                bitmap,
                previous,
                pixels: memory.cast(),
                len,
            })
        }
    }

    fn dc(&self) -> HDC {
        self.dc
    }

    fn pixels(&self) -> &[u32] {
        unsafe { slice::from_raw_parts(self.pixels, self.len) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Crop {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// The visible frame inside a window rectangle, clamped so it never reads
/// outside the captured DIB.
fn crop_rect(window: RECT, visible: RECT) -> Option<Crop> {
    if window.right <= window.left || window.bottom <= window.top {
        return None;
    }
    let left = visible.left.clamp(window.left, window.right);
    let top = visible.top.clamp(window.top, window.bottom);
    let right = visible.right.clamp(left, window.right);
    let bottom = visible.bottom.clamp(top, window.bottom);
    let width = (right - left) as u32;
    let height = (bottom - top) as u32;
    if width == 0 || height == 0 {
        return None;
    }
    Some(Crop {
        x: (left - window.left) as u32,
        y: (top - window.top) as u32,
        width,
        height,
    })
}

/// Scales `(width, height)` down to fit within `limit`, keeping the aspect
/// ratio and never enlarging the source.
fn fit_size(width: u32, height: u32, limit: (u32, u32)) -> (u32, u32) {
    if width <= limit.0 && height <= limit.1 {
        return (width, height);
    }
    let w = u64::from(width);
    let h = u64::from(height);
    let lim_w = u64::from(limit.0);
    let lim_h = u64::from(limit.1);
    if w * lim_h >= h * lim_w {
        let dst_w = limit.0;
        let dst_h = ((h * lim_w + w / 2) / w).clamp(1, lim_h) as u32;
        (dst_w, dst_h)
    } else {
        let dst_h = limit.1;
        let dst_w = ((w * lim_h + h / 2) / h).clamp(1, lim_w) as u32;
        (dst_w, dst_h)
    }
}

/// Crops `src` to `crop`, shrinks it into `limit` with an exact area-weighted
/// box average, and forces every pixel opaque. Returns `None` if every cropped
/// source pixel is black.
fn crop_and_shrink_opaque(
    src: &[u32],
    stride: u32,
    crop: Crop,
    limit: (u32, u32),
) -> Option<Picture> {
    if limit.0 == 0 || limit.1 == 0 || crop.width == 0 || crop.height == 0 {
        return None;
    }
    let stride = stride as usize;
    let crop_x = crop.x as usize;
    let crop_y = crop.y as usize;
    let src_w = crop.width;
    let src_h = crop.height;
    let src_w_usize = src_w as usize;
    let src_h_usize = src_h as usize;
    if crop_x + src_w_usize > stride || (crop_y + src_h_usize) * stride > src.len() {
        return None;
    }

    let (dst_w, dst_h) = fit_size(src_w, src_h, limit);
    let dst_w_usize = dst_w as usize;
    let dst_h_usize = dst_h as usize;
    let mut out = vec![0u32; dst_w_usize * dst_h_usize];
    let mut any_color = false;

    if dst_w == src_w && dst_h == src_h {
        for sy in 0..src_h_usize {
            let row = &src[(crop_y + sy) * stride + crop_x..][..src_w_usize];
            let dest_row = &mut out[sy * dst_w_usize..][..dst_w_usize];
            for (dest, &px) in dest_row.iter_mut().zip(row) {
                let rgb = px & 0x00FF_FFFF;
                any_color |= rgb != 0;
                *dest = 0xFF00_0000 | rgb;
            }
        }
    } else {
        // Separable exact box average: each source pixel has weight dst_w in X
        // and each destination pixel collects weight src_w, and likewise in Y.
        let mut h_row = vec![[0u32; 3]; dst_w_usize];
        let mut v_row = vec![[0u64; 3]; dst_w_usize];
        let inv_total = 1.0 / (f64::from(src_w) * f64::from(src_h));
        let mut dy = 0usize;
        let mut v_need = src_h;

        for sy in 0..src_h_usize {
            let row = &src[(crop_y + sy) * stride + crop_x..][..src_w_usize];
            let mut dx = 0usize;
            let mut h_need = src_w;
            let (mut hr, mut hg, mut hb) = (0u32, 0u32, 0u32);
            for &px in row {
                let pr = (px >> 16) & 0xFF;
                let pg = (px >> 8) & 0xFF;
                let pb = px & 0xFF;
                if dst_w < h_need {
                    hr += pr * dst_w;
                    hg += pg * dst_w;
                    hb += pb * dst_w;
                    h_need -= dst_w;
                } else {
                    hr += pr * h_need;
                    hg += pg * h_need;
                    hb += pb * h_need;
                    h_row[dx] = [hr, hg, hb];
                    dx += 1;
                    let left = dst_w - h_need;
                    hr = pr * left;
                    hg = pg * left;
                    hb = pb * left;
                    h_need = src_w - left;
                }
            }

            if dst_h < v_need {
                let weight = u64::from(dst_h);
                for (acc, &[r, g, b]) in v_row.iter_mut().zip(&h_row) {
                    acc[0] += u64::from(r) * weight;
                    acc[1] += u64::from(g) * weight;
                    acc[2] += u64::from(b) * weight;
                }
                v_need -= dst_h;
            } else {
                let w1 = u64::from(v_need);
                let left = dst_h - v_need;
                let w2 = u64::from(left);
                let out_row = &mut out[dy * dst_w_usize..][..dst_w_usize];
                for ((dest, acc), &[r, g, b]) in out_row.iter_mut().zip(&mut v_row).zip(&h_row) {
                    let r = u64::from(r);
                    let g = u64::from(g);
                    let b = u64::from(b);
                    let sr = acc[0] + r * w1;
                    let sg = acc[1] + g * w1;
                    let sb = acc[2] + b * w1;
                    any_color |= (sr | sg | sb) != 0;
                    let rr = ((sr as f64) * inv_total + 0.5) as u32;
                    let gg = ((sg as f64) * inv_total + 0.5) as u32;
                    let bb = ((sb as f64) * inv_total + 0.5) as u32;
                    *dest = 0xFF00_0000 | (rr.min(255) << 16) | (gg.min(255) << 8) | bb.min(255);
                    *acc = [r * w2, g * w2, b * w2];
                }
                dy += 1;
                v_need = src_h - left;
            }
        }
    }

    if !any_color {
        return None;
    }
    Some(Picture {
        width: dst_w,
        height: dst_h,
        pixels: out,
    })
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

    #[test]
    fn crop_rect_removes_invisible_borders_and_clamps_to_window() {
        // Normal window with 7-pixel invisible borders on left, right and bottom.
        let win = RECT {
            left: 93,
            top: 100,
            right: 1107,
            bottom: 807,
        };
        let visible = RECT {
            left: 100,
            top: 100,
            right: 1100,
            bottom: 800,
        };
        assert_eq!(
            crop_rect(win, visible),
            Some(Crop {
                x: 7,
                y: 0,
                width: 1000,
                height: 700,
            })
        );

        // Maximized window hanging off all four sides of the monitor.
        let max_win = RECT {
            left: -8,
            top: -8,
            right: 2568,
            bottom: 1560,
        };
        let max_vis = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1552,
        };
        assert_eq!(
            crop_rect(max_win, max_vis),
            Some(Crop {
                x: 8,
                y: 8,
                width: 2560,
                height: 1552,
            })
        );

        // A visible frame outside the window clamps to empty.
        let outside = RECT {
            left: 2000,
            top: 2000,
            right: 2100,
            bottom: 2100,
        };
        assert_eq!(crop_rect(win, outside), None);
    }

    #[test]
    fn fit_size_keeps_aspect_and_never_enlarges() {
        assert_eq!(fit_size(2560, 1600, (1280, 800)), (1280, 800));
        assert_eq!(fit_size(2560, 1600, (1000, 1000)), (1000, 625));
        assert_eq!(fit_size(800, 600, (1000, 1000)), (800, 600));
        assert_eq!(fit_size(100, 1000, (500, 500)), (50, 500));
        assert_eq!(fit_size(10000, 1, (500, 500)), (500, 1));
    }

    #[test]
    fn box_filter_crops_averages_and_rejects_all_black() {
        // 6x4 source with a 1-pixel black border around a 4x2 active interior.
        // Left half of interior is red, right half is blue; alpha is 0 in source.
        let mut src = vec![0u32; 6 * 4];
        for y in 1..3 {
            for x in 1..3 {
                src[y * 6 + x] = 0x00FF_0000;
            }
            for x in 3..5 {
                src[y * 6 + x] = 0x0000_00FF;
            }
        }
        let crop = Crop {
            x: 1,
            y: 1,
            width: 4,
            height: 2,
        };

        // 1:1 copy keeps both halves and forces alpha to 255.
        let full = crop_and_shrink_opaque(&src, 6, crop, (10, 10)).unwrap();
        assert_eq!((full.width, full.height), (4, 2));
        assert_eq!(full.pixels[0], 0xFFFF_0000);
        assert_eq!(full.pixels[3], 0xFF00_00FF);

        // 2x shrink averages 2x2 blocks of each solid half cleanly.
        let half = crop_and_shrink_opaque(&src, 6, crop, (2, 1)).unwrap();
        assert_eq!((half.width, half.height), (2, 1));
        assert_eq!(half.pixels, vec![0xFFFF_0000, 0xFF00_00FF]);

        // Shrinking to 1x1 averages red and blue evenly to purple.
        let one = crop_and_shrink_opaque(&src, 6, crop, (1, 1)).unwrap();
        assert_eq!((one.width, one.height), (1, 1));
        assert_eq!(one.pixels, vec![0xFF80_0080]);

        // Non-integer ratio (3 -> 2) is symmetric on [100, 200, 100].
        let row = vec![0x0064_6464, 0x00C8_C8C8, 0x0064_6464];
        let non_int = crop_and_shrink_opaque(
            &row,
            3,
            Crop {
                x: 0,
                y: 0,
                width: 3,
                height: 1,
            },
            (2, 1),
        )
        .unwrap();
        assert_eq!((non_int.width, non_int.height), (2, 1));
        assert_eq!(non_int.pixels[0], non_int.pixels[1]);
        assert_eq!(non_int.pixels[0], 0xFF85_8585);

        // An all-black crop returns None.
        let black = vec![0xFF00_0000; 4 * 4];
        assert!(
            crop_and_shrink_opaque(
                &black,
                4,
                Crop {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                },
                (2, 2),
            )
            .is_none()
        );
    }
}
