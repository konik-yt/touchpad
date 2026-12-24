//! Finds the windows that the user can switch to, takes their pictures and
//! brings one to the front.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use std::{slice, thread};

use windows::Win32::Foundation::{
    CloseHandle, HWND, LPARAM, PROPERTYKEY, RECT, RPC_E_CHANGED_MODE, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDIBits, GetMonitorInfoW, GetObjectW,
    HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DI_MASK, DI_NORMAL, DestroyIcon, DrawIconEx, EnumWindows, GA_ROOT, GA_ROOTOWNER, GCLP_HICON,
    GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassLongPtrW, GetClassNameW, GetForegroundWindow,
    GetIconInfo, GetLastActivePopup, GetShellWindow, GetWindow, GetWindowDisplayAffinity,
    GetWindowLongW, GetWindowPlacement, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, HICON, ICON_BIG, ICON_SMALL2, ICONINFO, IsHungAppWindow, IsIconic,
    IsWindow, IsWindowVisible, PrivateExtractIconsW, SMTO_ABORTIFHUNG, SW_RESTORE,
    SendMessageTimeoutW, SetForegroundWindow, ShowWindowAsync, WDA_NONE, WINDOWPLACEMENT,
    WM_GETICON, WPF_RESTORETOMAXIMIZED, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, GUID, HSTRING, PWSTR};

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
pub fn icon(window: &Window, size: u32) -> Option<Picture> {
    icon_with_source(window, size).map(|(picture, _)| picture)
}

/// Brings a window to the front, and opens it again if it is minimized. Returns
/// whether it is in front afterwards.
pub fn activate(window: &Window) -> bool {
    let hwnd = window.hwnd();
    if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return false;
    }

    // Activate an open dialog or popup owned by the window instead of the
    // blocked owner underneath it.
    let popup = unsafe { GetLastActivePopup(hwnd) };
    let target = if !popup.is_invalid()
        && unsafe { IsWindow(Some(popup)) }.as_bool()
        && unsafe { IsWindowVisible(popup) }.as_bool()
    {
        popup
    } else {
        hwnd
    };

    // An empty mouse move makes this background process the one with the last
    // input so Windows allows SetForegroundWindow without pressing any key.
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_MOVE,
                ..Default::default()
            },
        },
    };
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };

    // ShowWindowAsync posts the restore message so it cannot block on a hung app.
    if unsafe { IsIconic(hwnd) }.as_bool() {
        let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
    }
    if target != hwnd && unsafe { IsIconic(target) }.as_bool() {
        let _ = unsafe { ShowWindowAsync(target, SW_RESTORE) };
    }
    let _ = unsafe { SetForegroundWindow(target) };

    if wait_for_front(hwnd, target, Duration::from_millis(100)) {
        return true;
    }

    // Retry once by briefly attaching to the foreground thread, skipping the
    // attach if either window is hung or was closed.
    if !unsafe { IsWindow(Some(target)) }.as_bool() || unsafe { IsHungAppWindow(target) }.as_bool()
    {
        return false;
    }
    let front = unsafe { GetForegroundWindow() };
    if !front.is_invalid() && unsafe { IsHungAppWindow(front) }.as_bool() {
        return false;
    }
    let our_thread = unsafe { GetCurrentThreadId() };
    let front_thread = if front.is_invalid() {
        0
    } else {
        unsafe { GetWindowThreadProcessId(front, None) }
    };
    {
        let _attach = ThreadAttach::new(our_thread, front_thread);
        let _ = unsafe { SetForegroundWindow(target) };
    }
    wait_for_front(hwnd, target, Duration::from_millis(100))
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

    fn fill_bytes(&mut self, value: u8) {
        unsafe { self.pixels.write_bytes(value, self.len) };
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

/// Which source supplied an icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconSource {
    StoreApp,
    WindowBig,
    WindowSmall,
    Class,
    ProgramFile,
}

/// `PKEY_AppUserModel_ID` = `{9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}`, pid 5.
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

fn icon_with_source(window: &Window, size: u32) -> Option<(Picture, IconSource)> {
    if size == 0 {
        return None;
    }
    let hwnd = window.hwnd();
    if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return None;
    }

    let path = program_path(hwnd);
    let is_store_host = path.as_deref().is_some_and(is_application_frame_host);
    if is_store_host && let Some(picture) = store_app_icon(hwnd, size) {
        return Some((picture, IconSource::StoreApp));
    }

    // Try window and class icons in priority order. If one is already at least
    // `size` pixels wide, use it right away. Otherwise keep the largest as a
    // fallback and check the program file for a higher-resolution resource.
    let mut best: Option<(HICON, u32, IconSource)> = None;
    let candidates = [
        (IconSource::WindowBig, send_get_icon(hwnd, ICON_BIG)),
        (IconSource::WindowSmall, send_get_icon(hwnd, ICON_SMALL2)),
        (IconSource::Class, class_icon(hwnd)),
    ];
    for (source, hicon) in candidates {
        let Some(hicon) = hicon else {
            continue;
        };
        let native = icon_native_size(hicon);
        if native >= size
            && let Some(picture) = draw_icon(hicon, size)
        {
            return Some((picture, source));
        }
        if best.is_none_or(|(_, best_native, _)| native > best_native) {
            best = Some((hicon, native, source));
        }
    }

    if !is_store_host
        && let Some(path) = path.as_deref()
        && let Some(picture) = extract_program_icon(path, size)
    {
        return Some((picture, IconSource::ProgramFile));
    }

    if !is_store_host && let Some(picture) = store_app_icon(hwnd, size) {
        return Some((picture, IconSource::StoreApp));
    }

    let (hicon, _, source) = best?;
    draw_icon(hicon, size).map(|picture| (picture, source))
}

/// Ensures COM is initialised on the calling thread and balances the call when
/// dropped. Safe to repeat on worker threads and when COM is already active in
/// another apartment mode.
struct ComGuard(bool);

impl ComGuard {
    fn enter() -> Option<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_ok() {
            Some(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Some(Self(false))
        } else {
            None
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct OwnedIcon(HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

struct OwnedDc(HDC);

impl Drop for OwnedDc {
    fn drop(&mut self) {
        let _ = unsafe { DeleteDC(self.0) };
    }
}

fn program_path(hwnd: HWND) -> Option<PathBuf> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
    }
    Some(PathBuf::from(OsString::from_wide(&path[..len as usize])))
}

fn is_application_frame_host(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("ApplicationFrameHost.exe"))
}

fn send_get_icon(hwnd: HWND, kind: u32) -> Option<HICON> {
    let mut result = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETICON,
            WPARAM(kind as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            50,
            Some(&mut result),
        )
    };
    if ok.0 == 0 || result == 0 {
        return None;
    }
    Some(HICON(result as *mut _))
}

fn class_icon(hwnd: HWND) -> Option<HICON> {
    let raw = unsafe { GetClassLongPtrW(hwnd, GCLP_HICON) };
    if raw == 0 {
        return None;
    }
    Some(HICON(raw as *mut _))
}

fn bitmap_size(bitmap: HBITMAP) -> Option<(u32, u32)> {
    let mut info = BITMAP::default();
    let written = unsafe {
        GetObjectW(
            bitmap.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut info).cast()),
        )
    };
    if written == 0 {
        return None;
    }
    let w = info.bmWidth.unsigned_abs();
    let h = info.bmHeight.unsigned_abs();
    (w > 0 && h > 0).then_some((w, h))
}

fn icon_native_size(icon: HICON) -> u32 {
    let mut info = ICONINFO::default();
    if unsafe { GetIconInfo(icon, &mut info) }.is_err() {
        return 0;
    }
    let size = if !info.hbmColor.is_invalid() {
        bitmap_size(info.hbmColor).map_or(0, |(w, h)| w.max(h))
    } else if !info.hbmMask.is_invalid() {
        // A monochrome icon stacks its AND and XOR masks vertically.
        bitmap_size(info.hbmMask).map_or(0, |(w, h)| w.max(h / 2))
    } else {
        0
    };
    unsafe {
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(info.hbmColor.into());
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(info.hbmMask.into());
        }
    }
    size
}

fn extract_program_icon(path: &Path, size: u32) -> Option<Picture> {
    let mut file = [0u16; 260];
    let name: Vec<u16> = path.as_os_str().encode_wide().collect();
    if name.len() >= file.len() {
        return shell_item_icon(&HSTRING::from(path), size);
    }
    file[..name.len()].copy_from_slice(&name);
    let mut icons = [HICON::default()];
    let count = unsafe {
        PrivateExtractIconsW(
            &file,
            0,
            size as i32,
            size as i32,
            Some(&mut icons),
            None,
            0,
        )
    };
    if count == 0 || count == u32::MAX || icons[0].is_invalid() {
        return None;
    }
    let owned = OwnedIcon(icons[0]);
    draw_icon(owned.0, size)
}

fn store_app_icon(hwnd: HWND, size: u32) -> Option<Picture> {
    let _com = ComGuard::enter()?;
    let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(hwnd) }.ok()?;
    let value = unsafe { store.GetValue(&PKEY_APP_USER_MODEL_ID) }.ok()?;
    let aumid = value.to_string();
    if aumid.is_empty() {
        return None;
    }
    shell_item_icon(&HSTRING::from(format!("shell:AppsFolder\\{aumid}")), size)
}

fn shell_item_icon(parsing_name: &HSTRING, size: u32) -> Option<Picture> {
    let _com = ComGuard::enter()?;
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(parsing_name, None) }.ok()?;
    let target = SIZE {
        cx: i32::try_from(size).ok()?,
        cy: i32::try_from(size).ok()?,
    };
    let bitmap = unsafe { factory.GetImage(target, SIIGBF_RESIZETOFIT | SIIGBF_ICONONLY) }
        .or_else(|_| unsafe { factory.GetImage(target, SIIGBF_RESIZETOFIT) })
        .ok()?;
    let owned = OwnedBitmap(bitmap);
    bitmap_to_picture(owned.0, size)
}

/// Draws an `HICON` into a `size` by `size` premultiplied `Picture`. Icons
/// without an alpha channel get their transparency from their mask.
fn draw_icon(icon: HICON, size: u32) -> Option<Picture> {
    let side = i32::try_from(size).ok()?;
    let mut dib = Dib::new(size, size)?;
    unsafe { DrawIconEx(dib.dc(), 0, 0, icon, side, side, 0, None, DI_NORMAL) }.ok()?;
    let _ = unsafe { GdiFlush() };
    let mut pixels = dib.pixels().to_vec();

    if pixels.iter().all(|&p| p >> 24 == 0) {
        // An icon without transparency data has a mask instead. Drawn on white,
        // the mask is black where the icon is visible.
        dib.fill_bytes(0xFF);
        let _ = unsafe { DrawIconEx(dib.dc(), 0, 0, icon, side, side, 0, None, DI_MASK) };
        let _ = unsafe { GdiFlush() };
        for (pixel, &mask) in pixels.iter_mut().zip(dib.pixels()) {
            *pixel = if mask & 0xFF == 0 {
                *pixel | 0xFF00_0000
            } else {
                0
            };
        }
    } else if pixels.iter().any(|&p| exceeds_alpha(p)) {
        for pixel in &mut pixels {
            *pixel = premultiply(*pixel);
        }
    }

    if pixels.iter().all(|&p| p == 0) {
        return None;
    }
    Some(Picture {
        width: size,
        height: size,
        pixels,
    })
}

fn bitmap_to_picture(bitmap: HBITMAP, limit: u32) -> Option<Picture> {
    let (width, height) = bitmap_size(bitmap)?;
    let len = (width as usize).checked_mul(height as usize)?;
    let mut pixels = vec![0u32; len];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: i32::try_from(width).ok()?,
            // Negative height reads rows from top to bottom.
            biHeight: -i32::try_from(height).ok()?,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let dc = unsafe { CreateCompatibleDC(None) };
    if dc.is_invalid() {
        return None;
    }
    let dc = OwnedDc(dc);
    let lines = unsafe {
        GetDIBits(
            dc.0,
            bitmap,
            0,
            height,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }

    if pixels.iter().all(|&p| p >> 24 == 0) {
        if pixels.iter().all(|&p| p & 0x00FF_FFFF == 0) {
            return None;
        }
        for pixel in &mut pixels {
            *pixel |= 0xFF00_0000;
        }
    } else if pixels.iter().any(|&p| exceeds_alpha(p)) {
        // Straight alpha has channels brighter than alpha; premultiply it.
        for pixel in &mut pixels {
            *pixel = premultiply(*pixel);
        }
    }

    if width > limit || height > limit {
        return shrink_premultiplied(&pixels, width, height, (limit, limit));
    }
    if pixels.iter().all(|&p| p == 0) {
        return None;
    }
    Some(Picture {
        width,
        height,
        pixels,
    })
}

/// Whether any colour channel is brighter than the alpha, which means the pixel
/// is not premultiplied.
fn exceeds_alpha(pixel: u32) -> bool {
    let a = pixel >> 24;
    let r = (pixel >> 16) & 0xFF;
    let g = (pixel >> 8) & 0xFF;
    let b = pixel & 0xFF;
    r > a || g > a || b > a
}

/// Multiplies the colour channels of a 0xAARRGGBB pixel by its alpha.
fn premultiply(pixel: u32) -> u32 {
    let a = pixel >> 24;
    if a == 255 {
        return pixel;
    }
    if a == 0 {
        return 0;
    }
    let r = (((pixel >> 16) & 0xFF) * a + 127) / 255;
    let g = (((pixel >> 8) & 0xFF) * a + 127) / 255;
    let b = ((pixel & 0xFF) * a + 127) / 255;
    (a << 24) | (r << 16) | (g << 8) | b
}

/// Shrinks a premultiplied 0xAARRGGBB image to fit into `limit` with an exact
/// area-weighted box average across all four channels.
fn shrink_premultiplied(src: &[u32], src_w: u32, src_h: u32, limit: (u32, u32)) -> Option<Picture> {
    if limit.0 == 0 || limit.1 == 0 || src_w == 0 || src_h == 0 {
        return None;
    }
    let src_w_usize = src_w as usize;
    let src_h_usize = src_h as usize;
    if src_w_usize.checked_mul(src_h_usize)? > src.len() {
        return None;
    }
    let (dst_w, dst_h) = fit_size(src_w, src_h, limit);
    let dst_w_usize = dst_w as usize;
    let dst_h_usize = dst_h as usize;
    let mut out = vec![0u32; dst_w_usize * dst_h_usize];
    let mut h_row = vec![[0u32; 4]; dst_w_usize];
    let mut v_row = vec![[0u64; 4]; dst_w_usize];
    let inv_total = 1.0 / (f64::from(src_w) * f64::from(src_h));
    let mut dy = 0usize;
    let mut v_need = src_h;

    for sy in 0..src_h_usize {
        let row = &src[sy * src_w_usize..][..src_w_usize];
        let mut dx = 0usize;
        let mut h_need = src_w;
        let (mut ha, mut hr, mut hg, mut hb) = (0u32, 0u32, 0u32, 0u32);
        for &px in row {
            let pa = px >> 24;
            let pr = (px >> 16) & 0xFF;
            let pg = (px >> 8) & 0xFF;
            let pb = px & 0xFF;
            if dst_w < h_need {
                ha += pa * dst_w;
                hr += pr * dst_w;
                hg += pg * dst_w;
                hb += pb * dst_w;
                h_need -= dst_w;
            } else {
                ha += pa * h_need;
                hr += pr * h_need;
                hg += pg * h_need;
                hb += pb * h_need;
                h_row[dx] = [ha, hr, hg, hb];
                dx += 1;
                let left = dst_w - h_need;
                ha = pa * left;
                hr = pr * left;
                hg = pg * left;
                hb = pb * left;
                h_need = src_w - left;
            }
        }

        if dst_h < v_need {
            let weight = u64::from(dst_h);
            for (acc, &[a, r, g, b]) in v_row.iter_mut().zip(&h_row) {
                acc[0] += u64::from(a) * weight;
                acc[1] += u64::from(r) * weight;
                acc[2] += u64::from(g) * weight;
                acc[3] += u64::from(b) * weight;
            }
            v_need -= dst_h;
        } else {
            let w1 = u64::from(v_need);
            let left = dst_h - v_need;
            let w2 = u64::from(left);
            let out_row = &mut out[dy * dst_w_usize..][..dst_w_usize];
            for ((dest, acc), &[a, r, g, b]) in out_row.iter_mut().zip(&mut v_row).zip(&h_row) {
                let (a, r, g, b) = (u64::from(a), u64::from(r), u64::from(g), u64::from(b));
                let sa = acc[0] + a * w1;
                let sr = acc[1] + r * w1;
                let sg = acc[2] + g * w1;
                let sb = acc[3] + b * w1;
                let aa = (((sa as f64) * inv_total + 0.5) as u32).min(255);
                let rr = (((sr as f64) * inv_total + 0.5) as u32).min(aa);
                let gg = (((sg as f64) * inv_total + 0.5) as u32).min(aa);
                let bb = (((sb as f64) * inv_total + 0.5) as u32).min(aa);
                *dest = (aa << 24) | (rr << 16) | (gg << 8) | bb;
                *acc = [a * w2, r * w2, g * w2, b * w2];
            }
            dy += 1;
            v_need = src_h - left;
        }
    }

    if out.iter().all(|&p| p == 0) {
        return None;
    }
    Some(Picture {
        width: dst_w,
        height: dst_h,
        pixels: out,
    })
}

struct ThreadAttach {
    from: u32,
    to: u32,
    attached: bool,
}

impl ThreadAttach {
    fn new(from: u32, to: u32) -> Self {
        let attached = from != 0
            && to != 0
            && from != to
            && unsafe { AttachThreadInput(from, to, true) }.as_bool();
        Self { from, to, attached }
    }
}

impl Drop for ThreadAttach {
    fn drop(&mut self) {
        if self.attached {
            let _ = unsafe { AttachThreadInput(self.from, self.to, false) };
        }
    }
}

fn is_front_window(hwnd: HWND, target: HWND) -> bool {
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() {
        return false;
    }
    if front == target || front == hwnd {
        return true;
    }
    let root = unsafe { GetAncestor(front, GA_ROOT) };
    if root == target || root == hwnd {
        return true;
    }
    let mut current = if !root.is_invalid() { root } else { front };
    for _ in 0..64 {
        let Ok(owner) = (unsafe { GetWindow(current, GW_OWNER) }) else {
            break;
        };
        if owner.is_invalid() || owner == current {
            break;
        }
        if owner == target || owner == hwnd {
            return true;
        }
        current = owner;
    }
    false
}

fn wait_for_front(hwnd: HWND, target: HWND, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return false;
        }
        if is_front_window(hwnd, target) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5).min(deadline - now));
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

    #[test]
    fn premultiply_scales_colour_channels_by_alpha() {
        assert_eq!(premultiply(0x00FF_8040), 0x0000_0000);
        assert_eq!(premultiply(0xFFFF_8040), 0xFFFF_8040);
        // 50% alpha (0x80 = 128): 255*128/255 = 128, 128*128/255 = 64.
        assert_eq!(premultiply(0x80FF_8000), 0x8080_4000);
        assert!(exceeds_alpha(0x80FF_0000));
        assert!(!exceeds_alpha(0x8080_0000));
    }

    #[test]
    fn icon_without_alpha_gets_transparency_from_its_mask() {
        use windows::Win32::Graphics::Gdi::CreateBitmap;
        use windows::Win32::UI::WindowsAndMessaging::CreateIconIndirect;

        // 32 by 32 pixels: blue without alpha, visible only in the middle 16 by 16.
        let blue = [0x0000_00FFu32; 32 * 32];
        let mut mask = [0u8; 32 * 4];
        for (row, bytes) in mask.chunks_mut(4).enumerate() {
            let hole = if (8..24).contains(&row) {
                0x00FF_FF00u32
            } else {
                0
            };
            bytes.copy_from_slice(&(!hole).to_be_bytes());
        }
        let icon = unsafe {
            let color = CreateBitmap(32, 32, 1, 32, Some(blue.as_ptr().cast()));
            let mask = CreateBitmap(32, 32, 1, 1, Some(mask.as_ptr().cast()));
            let info = ICONINFO {
                fIcon: true.into(),
                hbmMask: mask,
                hbmColor: color,
                ..Default::default()
            };
            let icon = CreateIconIndirect(&info).unwrap();
            let _ = DeleteObject(color.into());
            let _ = DeleteObject(mask.into());
            OwnedIcon(icon)
        };
        assert_eq!(icon_native_size(icon.0), 32);
        let picture = draw_icon(icon.0, 64).unwrap();
        assert_eq!((picture.width, picture.height), (64, 64));
        let at = |x: usize, y: usize| picture.pixels[y * 64 + x];
        assert_eq!(at(32, 32), 0xFF00_00FF);
        assert_eq!(at(2, 2), 0);
        assert_eq!(at(60, 32), 0);
    }

    #[test]
    fn program_file_icon_is_premultiplied_and_has_transparency() {
        let explorer = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("explorer.exe");
        let picture = extract_program_icon(&explorer, 64).unwrap();
        assert_eq!((picture.width, picture.height), (64, 64));
        assert!(picture.pixels.iter().any(|&p| p >> 24 == 255));
        assert!(picture.pixels.iter().any(|&p| p >> 24 == 0));
        assert!(picture.pixels.iter().all(|&p| !exceeds_alpha(p)));
    }

    #[test]
    fn com_guard_can_repeat_on_fresh_and_mta_threads() {
        use windows::Win32::System::Com::COINIT_MULTITHREADED;

        let handle = std::thread::spawn(|| {
            // Repeats cleanly on a fresh worker thread.
            for _ in 0..3 {
                let _g1 = ComGuard::enter().unwrap();
                let _g2 = ComGuard::enter().unwrap();
            }
            // Still succeeds when COM is already active as MTA on the thread.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            assert!(hr.is_ok());
            {
                let guard = ComGuard::enter().unwrap();
                assert!(!guard.0);
            }
            unsafe { CoUninitialize() };
        });
        handle.join().unwrap();
    }

    #[test]
    fn closed_window_returns_none_and_fails_activation() {
        let closed = Window {
            handle: 0,
            title: "Closed".into(),
            frame: RECT::default(),
            minimized: false,
        };
        assert!(picture(&closed, (100, 100)).is_none());
        assert!(icon(&closed, 64).is_none());
        assert!(!activate(&closed));
    }

    mod desktop_tests {
        use std::sync::Once;
        use std::sync::mpsc;

        use windows::Win32::Foundation::{COLORREF, LRESULT};
        use windows::Win32::Graphics::Gdi::{
            BeginPaint, CreateSolidBrush, EndPaint, EnumDisplayMonitors, FillRect, HMONITOR,
            PAINTSTRUCT, UpdateWindow,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
            GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW, MSG, PostMessageW,
            PostQuitMessage, RegisterClassW, SW_MINIMIZE, SW_SHOWNOACTIVATE,
            SetWindowDisplayAffinity, SetWindowLongPtrW, ShowWindow, TranslateMessage,
            WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_CREATE, WM_DESTROY,
            WM_PAINT, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_POPUP,
        };
        use windows::core::{PCWSTR, w};

        use super::*;

        const TEST_CLASS: PCWSTR = w!("TouchpadSwitcherTestWindow");

        fn enable_dpi_awareness() {
            static INIT: Once = Once::new();
            INIT.call_once(|| {
                let _ = unsafe {
                    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                };
            });
        }

        /// Finds the 2560x1600 laptop panel with `EnumDisplayMonitors` so test
        /// windows never appear on the user's main monitor.
        fn laptop_panel_origin() -> Option<(i32, i32)> {
            enable_dpi_awareness();
            let mut panels: Vec<RECT> = Vec::new();
            unsafe extern "system" fn collect_monitor(
                monitor: HMONITOR,
                _dc: HDC,
                _rect: *mut RECT,
                param: LPARAM,
            ) -> BOOL {
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
                    let list = unsafe { &mut *(param.0 as *mut Vec<RECT>) };
                    list.push(info.rcMonitor);
                }
                true.into()
            }
            let _ = unsafe {
                EnumDisplayMonitors(
                    None,
                    None,
                    Some(collect_monitor),
                    LPARAM(&raw mut panels as isize),
                )
            };
            let panel = panels
                .into_iter()
                .find(|r| r.right - r.left == 2560 && r.bottom - r.top == 1600)?;
            Some((panel.left + 80, panel.top + 80))
        }

        struct TestWindow {
            hwnd: HWND,
            thread: Option<thread::JoinHandle<()>>,
        }

        impl TestWindow {
            fn spawn(
                title: &str,
                style: WINDOW_STYLE,
                ex_style: WINDOW_EX_STYLE,
                owner: Option<HWND>,
                rect: (i32, i32, i32, i32),
                color_rgb: u32,
            ) -> Self {
                enable_dpi_awareness();
                static REGISTER: Once = Once::new();
                REGISTER.call_once(|| unsafe {
                    let instance = GetModuleHandleW(None).unwrap();
                    let class = WNDCLASSW {
                        lpfnWndProc: Some(test_wndproc),
                        hInstance: instance.into(),
                        lpszClassName: TEST_CLASS,
                        ..Default::default()
                    };
                    let _ = RegisterClassW(&class);
                });

                let title = title.to_string();
                let owner_raw = owner.map_or(0isize, |h| h.0 as isize);
                // Convert 0x00RRGGBB into GDI COLORREF 0x00BBGGRR.
                let colorref = ((color_rgb & 0xFF) << 16)
                    | (color_rgb & 0x0000_FF00)
                    | ((color_rgb >> 16) & 0xFF);
                let (tx, rx) = mpsc::channel();
                let handle = thread::spawn(move || unsafe {
                    let instance = GetModuleHandleW(None).unwrap();
                    let owner = if owner_raw == 0 {
                        None
                    } else {
                        Some(HWND(owner_raw as _))
                    };
                    let hwnd = CreateWindowExW(
                        ex_style,
                        TEST_CLASS,
                        &HSTRING::from(title),
                        style,
                        rect.0,
                        rect.1,
                        rect.2,
                        rect.3,
                        owner,
                        None,
                        Some(instance.into()),
                        Some(colorref as usize as *const _),
                    )
                    .unwrap();
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = UpdateWindow(hwnd);
                    let _ = tx.send(hwnd.0 as isize);

                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                });

                let raw = rx.recv().unwrap();
                // Give DWM a moment to compose the new surface.
                thread::sleep(Duration::from_millis(60));
                Self {
                    hwnd: HWND(raw as _),
                    thread: Some(handle),
                }
            }

            fn as_window(&self) -> Window {
                let minimized = unsafe { IsIconic(self.hwnd) }.as_bool();
                Window {
                    handle: self.hwnd.0 as isize,
                    title: window_title(self.hwnd).unwrap_or_default(),
                    frame: window_frame(self.hwnd, minimized),
                    minimized,
                }
            }
        }

        impl Drop for TestWindow {
            fn drop(&mut self) {
                let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                if let Some(handle) = self.thread.take() {
                    let _ = handle.join();
                }
            }
        }

        unsafe extern "system" fn test_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            unsafe {
                match msg {
                    WM_CREATE => {
                        let cs = &*(lparam.0 as *const CREATESTRUCTW);
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                        LRESULT(0)
                    }
                    WM_PAINT => {
                        let mut ps = PAINTSTRUCT::default();
                        let dc = BeginPaint(hwnd, &mut ps);
                        let color = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32;
                        let brush = CreateSolidBrush(COLORREF(color));
                        let mut rect = RECT::default();
                        let _ = GetClientRect(hwnd, &mut rect);
                        let _ = FillRect(dc, &rect, brush);
                        let _ = DeleteObject(brush.into());
                        let _ = EndPaint(hwnd, &ps);
                        LRESULT(0)
                    }
                    WM_CLOSE => {
                        let _ = DestroyWindow(hwnd);
                        LRESULT(0)
                    }
                    WM_DESTROY => {
                        PostQuitMessage(0);
                        LRESULT(0)
                    }
                    _ => DefWindowProcW(hwnd, msg, wparam, lparam),
                }
            }
        }

        /// Restores the window that was in front when a test ends or panics.
        struct RestoreForeground(HWND);

        impl RestoreForeground {
            fn save() -> Self {
                Self(unsafe { GetForegroundWindow() })
            }
        }

        impl Drop for RestoreForeground {
            fn drop(&mut self) {
                if !self.0.is_invalid() && unsafe { IsWindow(Some(self.0)) }.as_bool() {
                    let prev = Window {
                        handle: self.0.0 as isize,
                        title: String::new(),
                        frame: RECT::default(),
                        minimized: unsafe { IsIconic(self.0) }.as_bool(),
                    };
                    let _ = activate(&prev);
                }
            }
        }

        #[test]
        #[ignore = "shows a test window for a moment"]
        fn list_finds_real_test_window_and_excludes_own_process() {
            let (ox, oy) = laptop_panel_origin().expect("2560x1600 panel not found");
            // WS_EX_NOACTIVATE keeps focus untouched; WS_EX_APPWINDOW makes it
            // appear in Alt+Tab as required by the filter rules.
            let main = TestWindow::spawn(
                "Touchpad Switcher List Test",
                WS_POPUP,
                WS_EX_NOACTIVATE | WS_EX_APPWINDOW,
                None,
                (ox, oy, 160, 100),
                0x0020_80C0,
            );
            let tool = TestWindow::spawn(
                "Touchpad Switcher Tool Test",
                WS_POPUP,
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                None,
                (ox + 180, oy, 100, 80),
                0x00C0_8020,
            );

            let all = list_excluding(None);
            let found = all
                .iter()
                .find(|w| w.hwnd() == main.hwnd)
                .expect("test window should appear when own process is not excluded");
            assert_eq!(found.title, "Touchpad Switcher List Test");
            assert!(!found.minimized);
            assert!(found.frame.right > found.frame.left);
            assert!(found.frame.bottom > found.frame.top);
            assert!(
                !all.iter().any(|w| w.hwnd() == tool.hwnd),
                "tool window must not appear in Alt+Tab list"
            );

            // Public list() leaves out windows of this process.
            let public = list();
            assert!(!public.iter().any(|w| w.hwnd() == main.hwnd));
        }

        #[test]
        #[ignore = "shows a test window for a moment"]
        fn picture_captures_colour_and_skips_protected_and_minimized() {
            let (ox, oy) = laptop_panel_origin().expect("2560x1600 panel not found");
            let color = 0x0020_C040;
            let popup = TestWindow::spawn(
                "Touchpad Switcher Picture Test",
                WS_POPUP,
                WS_EX_NOACTIVATE,
                None,
                (ox, oy, 160, 100),
                color,
            );
            let win = popup.as_window();
            let pic = picture(&win, (80, 50)).expect("coloured popup should capture");
            assert_eq!((pic.width, pic.height), (80, 50));
            assert!(pic.pixels.iter().all(|&p| p >> 24 == 255));
            let center = pic.pixels
                [(pic.height as usize / 2) * pic.width as usize + (pic.width as usize / 2)];
            assert_eq!(center, 0xFF00_0000 | color);

            // A window that protects its content must return None.
            unsafe {
                let _ = SetWindowDisplayAffinity(popup.hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            assert!(picture(&win, (80, 50)).is_none());

            // A minimized window must return None.
            let minimized = Window {
                minimized: true,
                ..win
            };
            assert!(picture(&minimized, (80, 50)).is_none());
        }

        #[test]
        #[ignore = "changes the foreground window briefly"]
        fn activate_brings_normal_minimized_and_owned_popup_to_front() {
            let (ox, oy) = laptop_panel_origin().expect("2560x1600 panel not found");
            let _restore = RestoreForeground::save();
            let first = TestWindow::spawn(
                "Touchpad Switcher Activate One",
                WS_OVERLAPPEDWINDOW,
                WINDOW_EX_STYLE(0),
                None,
                (ox, oy, 360, 220),
                0x0020_A060,
            );
            let second = TestWindow::spawn(
                "Touchpad Switcher Activate Two",
                WS_OVERLAPPEDWINDOW,
                WINDOW_EX_STYLE(0),
                None,
                (ox + 100, oy + 60, 360, 220),
                0x0060_40C0,
            );
            let list = [first.as_window(), second.as_window()];

            assert!(activate(&list[0]));
            assert_eq!(in_front(&list), Some(0));

            assert!(activate(&list[1]));
            assert_eq!(in_front(&list), Some(1));

            // Minimize the first window and bring it back to the front.
            let _ = unsafe { ShowWindow(first.hwnd, SW_MINIMIZE) };
            thread::sleep(Duration::from_millis(80));
            assert!(unsafe { IsIconic(first.hwnd) }.as_bool());
            assert!(activate(&first.as_window()));
            assert!(!unsafe { IsIconic(first.hwnd) }.as_bool());
            assert_eq!(in_front(&list), Some(0));

            // A popup owned by the first window still counts as the first window in front.
            let owned_popup = TestWindow::spawn(
                "Touchpad Switcher Owned Popup",
                WS_POPUP,
                WINDOW_EX_STYLE(0),
                Some(first.hwnd),
                (ox + 60, oy + 60, 180, 120),
                0x00C0_4040,
            );
            assert!(activate(&owned_popup.as_window()));
            assert_eq!(in_front(&list), Some(0));
        }

        #[test]
        #[ignore = "measures real open windows"]
        fn measure_real_windows() {
            enable_dpi_awareness();
            let start = Instant::now();
            let windows = list();
            let list_ms = start.elapsed().as_secs_f64() * 1000.0;
            let front = in_front(&windows);
            eprintln!(
                "list(): {} windows in {:.2} ms (in_front={front:?})",
                windows.len(),
                list_ms
            );

            let mut sources_32 = [0usize; 5];
            let mut sources_128 = [0usize; 5];
            let source_idx = |s: IconSource| match s {
                IconSource::StoreApp => 0,
                IconSource::WindowBig => 1,
                IconSource::WindowSmall => 2,
                IconSource::Class => 3,
                IconSource::ProgramFile => 4,
            };

            for (i, win) in windows.iter().enumerate() {
                let fw = win.frame.right - win.frame.left;
                let fh = win.frame.bottom - win.frame.top;

                let t_pic = Instant::now();
                let pic = picture(win, (1280, 800));
                let pic_ms = t_pic.elapsed().as_secs_f64() * 1000.0;

                let t_i32 = Instant::now();
                let i32_res = icon_with_source(win, 32);
                let i32_ms = t_i32.elapsed().as_secs_f64() * 1000.0;

                let t_i128 = Instant::now();
                let i128_res = icon_with_source(win, 128);
                let i128_ms = t_i128.elapsed().as_secs_f64() * 1000.0;

                if let Some((ref p, src)) = i32_res {
                    sources_32[source_idx(src)] += 1;
                    assert!(p.pixels.iter().all(|&px| !exceeds_alpha(px)));
                }
                if let Some((ref p, src)) = i128_res {
                    sources_128[source_idx(src)] += 1;
                    assert!(p.pixels.iter().all(|&px| !exceeds_alpha(px)));
                }

                let mut affinity = 0u32;
                let aff_ok = unsafe { GetWindowDisplayAffinity(win.hwnd(), &mut affinity) }.is_ok();
                eprintln!(
                    "  [{i}] frame={fw}x{fh} min={} aff={aff_ok}:{affinity} | pic={} ({:.2} ms) | icon32={} ({:.2} ms) | icon128={} ({:.2} ms)",
                    win.minimized,
                    pic.as_ref()
                        .map_or_else(|| "None".into(), |p| format!("{}x{}", p.width, p.height)),
                    pic_ms,
                    i32_res.as_ref().map_or_else(
                        || "None".into(),
                        |(p, s)| format!("{}x{}:{s:?}", p.width, p.height),
                    ),
                    i32_ms,
                    i128_res.as_ref().map_or_else(
                        || "None".into(),
                        |(p, s)| format!("{}x{}:{s:?}", p.width, p.height),
                    ),
                    i128_ms,
                );
            }

            eprintln!(
                "icon(32) sources: StoreApp={}, WindowBig={}, WindowSmall={}, Class={}, ProgramFile={}",
                sources_32[0], sources_32[1], sources_32[2], sources_32[3], sources_32[4]
            );
            eprintln!(
                "icon(128) sources: StoreApp={}, WindowBig={}, WindowSmall={}, Class={}, ProgramFile={}",
                sources_128[0], sources_128[1], sources_128[2], sources_128[3], sources_128[4]
            );

            // Benchmark pure-Rust box filter on a 2560x1600 buffer without showing a window.
            let src = vec![0x0030_70B0u32; 2560 * 1600];
            let crop = Crop {
                x: 0,
                y: 0,
                width: 2560,
                height: 1600,
            };
            let mut shrink_ms = Vec::new();
            for _ in 0..5 {
                let t = Instant::now();
                let pic = crop_and_shrink_opaque(&src, 2560, crop, (1280, 800)).unwrap();
                shrink_ms.push(t.elapsed().as_secs_f64() * 1000.0);
                assert_eq!((pic.width, pic.height), (1280, 800));
            }
            eprintln!("2560x1600 -> 1280x800 box filter (ms): {shrink_ms:.2?}");
        }
    }
}
