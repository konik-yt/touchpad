//! Finds the windows that the user can switch to, takes their pictures and
//! brings one to the front.

use std::iter::successors;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use std::{slice, thread};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWINDOWATTRIBUTE, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, GdiFlush, GetDC, GetMonitorInfoW, GetObjectW,
    HALFTONE, HBITMAP, HDC, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, PatBlt,
    ReleaseDC, SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt, WHITENESS,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, IsWindowEnabled, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DI_MASK, DI_NORMAL, DrawIconEx, EnumChildWindows, EnumWindows, GA_ROOT, GA_ROOTOWNER,
    GCLP_HICON, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassLongPtrW, GetForegroundWindow,
    GetIconInfo, GetLastActivePopup, GetShellWindow, GetWindow, GetWindowDisplayAffinity,
    GetWindowLongW, GetWindowPlacement, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, HICON, ICON_BIG, ICON_SMALL2, ICONINFO, IsIconic, IsWindow,
    IsWindowVisible, PrivateExtractIconsW, SMTO_ABORTIFHUNG, SW_RESTORE, SendMessageTimeoutW,
    SetForegroundWindow, ShowWindowAsync, WDA_NONE, WINDOW_EX_STYLE, WINDOWPLACEMENT, WM_GETICON,
    WM_NULL, WPF_RESTORETOMAXIMIZED, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, Owned};

use crate::foreground;

use super::Picture;

/// Stops the walk through the owners of a window if they ever form a circle.
const MAX_CHAIN: usize = 64;
/// The alpha of a pixel that hides what is behind it.
const OPAQUE: u32 = 0xFF00_0000;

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
    let mut windows = Vec::new();
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut windows as isize)) };
    windows
}

/// The window in front, if it is one that `list` returns. A dialog or a child
/// of a listed window counts as that window.
pub fn in_front(windows: &[Window]) -> Option<usize> {
    let front = unsafe { GetForegroundWindow() };
    let listed = |hwnd| windows.iter().position(|window| window.hwnd() == hwnd);
    with_owners(front)
        .find_map(listed)
        .or_else(|| listed(representative(front)))
}

/// A picture of the visible frame, made smaller to fit into `limit` if needed.
/// `None` if the window is minimized, hangs, protects its content or is empty.
pub fn picture(window: &Window, limit: (u32, u32)) -> Option<Picture> {
    let hwnd = window.hwnd();
    // PrintWindow would wait for a window that hangs, so it has to answer first.
    if unsafe { IsIconic(hwnd) }.as_bool() || ask(hwnd, WM_NULL, 0, 200).is_none() {
        return None;
    }
    let mut protection = 0;
    unsafe { GetWindowDisplayAffinity(hwnd, &mut protection) }.ok()?;
    if protection != WDA_NONE.0 {
        return None;
    }

    // The window may have moved since it was listed, so its frame is read again.
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    let crop = crop(rect, visible_frame(hwnd))?;
    let width = (rect.right - rect.left) as u32;
    let height = (rect.bottom - rect.top) as u32;
    let crop_w = (crop.right - crop.left) as u32;
    let crop_h = (crop.bottom - crop.top) as u32;
    let (out_w, out_h) = fit((crop_w, crop_h), limit);

    // Capture into a device-dependent bitmap (lives in GDI/DWM memory instead of
    // this process's private working set) and scale-crop straight into the small
    // target DIB so even a maximized 4K window never spikes process memory.
    let ddb = Ddb::new(width, height)?;
    // Without this flag, windows that draw with the GPU stay black.
    const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
    if !unsafe { PrintWindow(hwnd, ddb.dc, PW_RENDERFULLCONTENT) }.as_bool() {
        return None;
    }
    let small = Dib::new(out_w, out_h)?;
    unsafe {
        if (out_w, out_h) == (crop_w, crop_h) {
            BitBlt(
                small.dc,
                0,
                0,
                out_w as i32,
                out_h as i32,
                Some(ddb.dc),
                crop.left,
                crop.top,
                SRCCOPY,
            )
            .ok()?;
        } else {
            SetStretchBltMode(small.dc, HALFTONE);
            let _ = SetBrushOrgEx(small.dc, 0, 0, None);
            if !StretchBlt(
                small.dc,
                0,
                0,
                out_w as i32,
                out_h as i32,
                Some(ddb.dc),
                crop.left,
                crop.top,
                crop_w as i32,
                crop_h as i32,
                SRCCOPY,
            )
            .as_bool()
            {
                return None;
            }
        }
    }
    drop(ddb);
    let mut pixels: Vec<u32> = small.pixels().iter().map(|&p| p | OPAQUE).collect();
    if pixels.iter().all(|&p| p == OPAQUE) {
        return None;
    }
    pixels.shrink_to_fit();
    Some(Picture {
        width: out_w,
        height: out_h,
        pixels,
    })
}

/// The icon of the window, or of its program, about `size` pixels wide.
/// Avoids Shell COM (`IShellItemImageFactory`), which permanently loads ~22 MB
/// of Windows Storage/Shell DLLs into the process.
pub fn icon(window: &Window, size: u32) -> Option<Picture> {
    let hwnd = window.hwnd();
    let target = uwp_child(hwnd).unwrap_or(hwnd);
    let program = foreground::owner(target).or_else(|| foreground::owner(hwnd));
    let own = own_icon(hwnd).or_else(|| (target != hwnd).then(|| own_icon(target)).flatten());
    let from_window = || own.and_then(|(icon, _)| draw_icon(icon, size));
    let from_file = || file_icon(&program.as_ref()?.path, size);

    // The icon of a window is often only 32 pixels wide, and the file has a
    // sharper one. But the file of a program like Python has the wrong icon.
    let sharp = own.is_some_and(|(_, width)| width >= size);
    if sharp || program.as_ref().is_some_and(|p| runs_others(&p.name())) {
        from_window().or_else(from_file)
    } else {
        from_file().or_else(from_window)
    }
}

/// For Store apps hosted inside `ApplicationFrameHost.exe`, finds the child
/// window owned by the actual app process so its executable icon can be read.
fn uwp_child(hwnd: HWND) -> Option<HWND> {
    let owner = foreground::owner(hwnd)?;
    if !owner
        .name()
        .eq_ignore_ascii_case("ApplicationFrameHost.exe")
    {
        return None;
    }
    let mut host_pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut host_pid)) };
    let mut state = (host_pid, HWND::default());
    let _ = unsafe {
        EnumChildWindows(
            Some(hwnd),
            Some(find_child),
            LPARAM(&raw mut state as isize),
        )
    };
    (!state.1.is_invalid()).then_some(state.1)
}

unsafe extern "system" fn find_child(child: HWND, param: LPARAM) -> BOOL {
    let state = unsafe { &mut *(param.0 as *mut (u32, HWND)) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(child, Some(&mut pid)) };
    if pid != 0 && pid != state.0 {
        state.1 = child;
        return false.into();
    }
    true.into()
}

/// Brings a window to the front, and opens it again if it is minimized. Returns
/// whether it is in front afterwards.
pub fn activate(window: &Window) -> bool {
    let hwnd = window.hwnd();
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return false;
    }
    // An open dialog blocks the window that owns it, so the dialog goes in front.
    // Other popups, such as a search box, leave the window enabled.
    let is_blocked = !unsafe { IsWindowEnabled(hwnd) }.as_bool();
    let dialog = with_owners(last_popup(hwnd))
        .take_while(|&window| window != hwnd)
        .find(|&window| is_blocked && is_shown(window));
    let target = dialog.unwrap_or(hwnd);

    // Windows only lets the process with the last input change the window in
    // front. An empty mouse move makes that this process, without any key.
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

    restore(hwnd);
    if target != hwnd {
        restore(target);
    }
    let _ = unsafe { SetForegroundWindow(target) };

    let deadline = Instant::now() + Duration::from_millis(200);
    loop {
        let front = unsafe { GetForegroundWindow() };
        if with_owners(front).any(|owner| owner == hwnd || owner == target) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Opens a minimized window again, without waiting for a program that hangs.
fn restore(hwnd: HWND) {
    if unsafe { IsIconic(hwnd) }.as_bool() {
        let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
    }
}

unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
    let windows = unsafe { &mut *(list.0 as *mut Vec<Window>) };
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
    let counts = is_shown(hwnd)
        && process != std::process::id()
        && hwnd != unsafe { GetShellWindow() }
        && in_alt_tab(ex_style(hwnd), representative(hwnd) == hwnd);
    if counts && let Some(title) = title(hwnd) {
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        windows.push(Window {
            handle: hwnd.0 as isize,
            title,
            frame: if minimized {
                frame_after_restore(hwnd)
            } else {
                visible_frame(hwnd)
            },
            minimized,
        });
    }
    true.into()
}

/// Whether Alt+Tab shows a visible window with this extended style.
fn in_alt_tab(ex_style: u32, represents_its_owners: bool) -> bool {
    let has = |style: WINDOW_EX_STYLE| ex_style & style.0 != 0;
    !has(WS_EX_TOOLWINDOW)
        && (has(WS_EX_APPWINDOW) || !has(WS_EX_NOACTIVATE) && represents_its_owners)
}

/// The top-level window of `hwnd`, then its owner, the owner of that, and so on.
fn with_owners(hwnd: HWND) -> impl Iterator<Item = HWND> {
    let top = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let owner = |window: &HWND| unsafe { GetWindow(*window, GW_OWNER) }.ok();
    successors(Some(top), owner).take(MAX_CHAIN)
}

/// The one window that Alt+Tab shows for a window and all its owners and
/// dialogs: the last active popup of the root owner, or its first owner that can
/// be listed. A bubble of a browser cannot, because it has no title.
fn representative(hwnd: HWND) -> HWND {
    with_owners(last_popup(hwnd))
        .find(|&window| {
            is_shown(window) && in_alt_tab(ex_style(window), true) && title(window).is_some()
        })
        .unwrap_or_else(|| unsafe { GetAncestor(hwnd, GA_ROOTOWNER) })
}

/// The last active window among all that belong together. Only the root owner
/// knows it.
fn last_popup(hwnd: HWND) -> HWND {
    unsafe { GetLastActivePopup(GetAncestor(hwnd, GA_ROOTOWNER)) }
}

/// Whether a window is visible on this virtual desktop, or minimized.
fn is_shown(hwnd: HWND) -> bool {
    // Windows cloaks suspended apps and the windows of other desktops.
    unsafe { IsWindowVisible(hwnd) }.as_bool()
        && dwm_attribute(hwnd, DWMWA_CLOAKED).unwrap_or(0u32) == 0
}

fn ex_style(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 }
}

/// The title. Windows keeps a copy of it, so this never waits for the program.
fn title(hwnd: HWND) -> Option<String> {
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    let mut text = vec![0u16; length as usize + 1];
    let length = unsafe { GetWindowTextW(hwnd, &mut text) };
    (length > 0).then(|| String::from_utf16_lossy(&text[..length as usize]))
}

fn dwm_attribute<T: Default>(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE) -> Option<T> {
    let mut value = T::default();
    let size = size_of::<T>() as u32;
    unsafe { DwmGetWindowAttribute(hwnd, attribute, (&raw mut value).cast(), size) }.ok()?;
    Some(value)
}

/// The frame on screen, without the invisible borders.
fn visible_frame(hwnd: HWND) -> RECT {
    dwm_attribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS).unwrap_or_else(|| {
        let mut rect = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
        rect
    })
}

/// The frame that a minimized window will have again.
fn frame_after_restore(hwnd: HWND) -> RECT {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if unsafe { GetWindowPlacement(hwnd, &mut placement) }.is_err() {
        return visible_frame(hwnd);
    }
    let normal = placement.rcNormalPosition;
    let mut screen = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromRect(&normal, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(monitor, &mut screen);
    }
    if placement.flags.contains(WPF_RESTORETOMAXIMIZED) {
        screen.rcWork
    } else {
        from_work_area(normal, screen.rcMonitor, screen.rcWork)
    }
}

/// Windows stores the normal position relative to the work area, which starts
/// beside a taskbar at the top or on the left. This makes it screen pixels.
fn from_work_area(normal: RECT, monitor: RECT, work: RECT) -> RECT {
    let (x, y) = (work.left - monitor.left, work.top - monitor.top);
    RECT {
        left: normal.left + x,
        top: normal.top + y,
        right: normal.right + x,
        bottom: normal.bottom + y,
    }
}

/// A device-dependent bitmap in GDI memory for capturing full-size windows
/// without committing a large buffer inside this process.
struct Ddb {
    dc: HDC,
    /// Freed after `drop` deletes `dc`.
    _bitmap: Owned<HBITMAP>,
}

impl Ddb {
    fn new(width: u32, height: u32) -> Option<Self> {
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            let dc = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, width as i32, height as i32);
            ReleaseDC(None, screen);
            if dc.is_invalid() || bitmap.is_invalid() {
                if !dc.is_invalid() {
                    let _ = DeleteDC(dc);
                }
                if !bitmap.is_invalid() {
                    let _ = Owned::new(bitmap);
                }
                return None;
            }
            let bitmap = Owned::new(bitmap);
            SelectObject(dc, (*bitmap).into());
            Some(Self {
                dc,
                _bitmap: bitmap,
            })
        }
    }
}

impl Drop for Ddb {
    fn drop(&mut self) {
        let _ = unsafe { DeleteDC(self.dc) };
    }
}

/// A bitmap in memory that Windows can draw on.
struct Dib {
    dc: HDC,
    /// Freed after `drop` has deleted the DC that uses it.
    _bitmap: Owned<HBITMAP>,
    pixels: *mut u32,
    len: usize,
}

impl Dib {
    fn new(width: u32, height: u32) -> Option<Self> {
        let mut memory = null_mut();
        let info = bitmap_info(width, height);
        unsafe {
            let bitmap =
                CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut memory, None, 0).ok()?;
            let bitmap = Owned::new(bitmap);
            let dc = CreateCompatibleDC(None);
            // Windows runs out of these when a program leaks them.
            if memory.is_null() || dc.is_invalid() {
                return None;
            }
            SelectObject(dc, (*bitmap).into());
            Some(Self {
                dc,
                _bitmap: bitmap,
                pixels: memory.cast(),
                len: width as usize * height as usize,
            })
        }
    }

    fn pixels(&self) -> &[u32] {
        unsafe {
            // Windows may still have drawing to do.
            let _ = GdiFlush();
            slice::from_raw_parts(self.pixels, self.len)
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        let _ = unsafe { DeleteDC(self.dc) };
    }
}

fn bitmap_info(width: u32, height: u32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative, so the first row is the top one.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The part of a window inside its visible frame, from the corner of the window.
fn crop(window: RECT, visible: RECT) -> Option<RECT> {
    let part = RECT {
        left: visible.left.max(window.left) - window.left,
        top: visible.top.max(window.top) - window.top,
        right: visible.right.min(window.right) - window.left,
        bottom: visible.bottom.min(window.bottom) - window.top,
    };
    (part.left < part.right && part.top < part.bottom).then_some(part)
}

/// The size that fits into `limit` with the same shape, but never a larger one.
fn fit((width, height): (u32, u32), limit: (u32, u32)) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let scale = (f64::from(limit.0) / w)
        .min(f64::from(limit.1) / h)
        .min(1.0);
    let side = |length: f64| ((length * scale).round() as u32).max(1);
    (side(w), side(h))
}

/// Cuts `crop` out of a picture with rows of `stride` pixels, makes it opaque
/// and shrinks it into `limit`. `None` if all is black, because then the window
/// has drawn nothing.
#[cfg(test)]
fn cut_out(pixels: &[u32], stride: u32, crop: RECT, limit: (u32, u32)) -> Option<Picture> {
    let columns = crop.left as usize..crop.right as usize;
    let rows = crop.top as usize..crop.bottom as usize;
    let size = (columns.len() as u32, rows.len() as u32);
    let lines = pixels.chunks_exact(stride as usize);
    let part: Vec<u32> = lines
        .skip(rows.start)
        .take(rows.len())
        .flat_map(|line| &line[columns.clone()])
        .map(|pixel| pixel | OPAQUE)
        .collect();
    if part.iter().all(|&pixel| pixel == OPAQUE) {
        return None;
    }
    let (width, height) = fit(size, limit);
    let pixels = if (width, height) == size {
        part
    } else {
        shrink(&part, size, (width, height))
    };
    Some(Picture {
        width,
        height,
        pixels,
    })
}

/// Makes an opaque picture smaller. Every new pixel is the exact average of the
/// area that it covers, so a pixel on an edge counts for both sides in part.
#[cfg(test)]
fn shrink(pixels: &[u32], from: (u32, u32), to: (u32, u32)) -> Vec<u32> {
    let per_area = 1.0 / (f64::from(from.0) * f64::from(from.1));
    let mut result = Vec::with_capacity(to.0 as usize * to.1 as usize);
    let mut row = vec![[0u32; 3]; to.0 as usize];
    let mut sums = vec![[0u64; 3]; to.0 as usize];
    // An old pixel is `to` units long and a new one `from`, so all is whole.
    let mut missing = from.1;
    for line in pixels.chunks_exact(from.0 as usize) {
        shrink_line(line, &mut row);
        let share = missing.min(to.1);
        add(&mut sums, &row, share);
        missing -= share;
        if missing == 0 {
            result.extend(sums.iter().map(|sum| {
                let [r, g, b] = sum.map(|sum| (sum as f64 * per_area + 0.5) as u32);
                OPAQUE | r << 16 | g << 8 | b
            }));
            let rest = to.1 - share;
            sums.fill([0; 3]);
            add(&mut sums, &row, rest);
            missing = from.1 - rest;
        }
    }
    result
}

/// Adds up the colours of a line for every pixel of the shorter `row`.
#[cfg(test)]
fn shrink_line(line: &[u32], row: &mut [[u32; 3]]) {
    let (from, to) = (line.len() as u32, row.len() as u32);
    let mut missing = from;
    let mut sum = [0; 3];
    let mut row = row.iter_mut();
    for &pixel in line {
        let color = [pixel >> 16 & 0xFF, pixel >> 8 & 0xFF, pixel & 0xFF];
        let share = missing.min(to);
        for (sum, color) in sum.iter_mut().zip(color) {
            *sum += color * share;
        }
        missing -= share;
        if missing == 0 {
            if let Some(done) = row.next() {
                *done = sum;
            }
            let rest = to - share;
            sum = color.map(|color| color * rest);
            missing = from - rest;
        }
    }
}

#[cfg(test)]
fn add(sums: &mut [[u64; 3]], row: &[[u32; 3]], share: u32) {
    for (sum, color) in sums.iter_mut().zip(row) {
        for (sum, &color) in sum.iter_mut().zip(color) {
            *sum += u64::from(color) * u64::from(share);
        }
    }
}

/// Whether a program only runs others, so its file does not have their icon.
fn runs_others(program: &str) -> bool {
    let program = program.to_lowercase();
    program.starts_with("java") || program.starts_with("python")
}

fn bitmap_size(bitmap: HBITMAP) -> (u32, u32) {
    let mut info = BITMAP::default();
    let size = size_of::<BITMAP>() as i32;
    unsafe { GetObjectW(bitmap.into(), size, Some((&raw mut info).cast())) };
    (info.bmWidth as u32, info.bmHeight as u32)
}

/// Sends a message to a window. `None` if the program does not answer in time.
fn ask(hwnd: HWND, message: u32, value: u32, limit_ms: u32) -> Option<usize> {
    let (value, mut answer) = (WPARAM(value as usize), 0);
    let answered = unsafe {
        SendMessageTimeoutW(
            hwnd,
            message,
            value,
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            limit_ms,
            Some(&mut answer),
        )
    };
    (answered.0 != 0).then_some(answer)
}

/// The widest icon that the window or its class has, and its width. The icon
/// belongs to the window.
fn own_icon(hwnd: HWND) -> Option<(HICON, u32)> {
    let own = |kind| ask(hwnd, WM_GETICON, kind, 50).unwrap_or(0);
    let class = unsafe { GetClassLongPtrW(hwnd, GCLP_HICON) };
    [class, own(ICON_SMALL2), own(ICON_BIG)]
        .into_iter()
        .filter(|&icon| icon != 0)
        .map(|icon| HICON(icon as _))
        .map(|icon| (icon, icon_width(icon)))
        .max_by_key(|&(_, width)| width)
}

fn icon_width(icon: HICON) -> u32 {
    let mut info = ICONINFO::default();
    // Windows makes copies of both bitmaps for the caller.
    let mask = unsafe {
        let _ = GetIconInfo(icon, &mut info);
        let _color = Owned::new(info.hbmColor);
        Owned::new(info.hbmMask)
    };
    bitmap_size(*mask).0
}

/// The first icon in a program file.
fn file_icon(path: &Path, size: u32) -> Option<Picture> {
    let mut name = [0; 260];
    let path: Vec<u16> = path.as_os_str().encode_wide().collect();
    // The rest stays zero, which ends the name.
    name[..259].get_mut(..path.len())?.copy_from_slice(&path);
    let mut icon = [HICON::default()];
    let side = size as i32;
    unsafe { PrivateExtractIconsW(&name, 0, side, side, Some(&mut icon), None, 0) };
    let icon = unsafe { Owned::new(icon[0]) };
    draw_icon(*icon, size)
}

fn draw_icon(icon: HICON, size: u32) -> Option<Picture> {
    let bitmap = Dib::new(size, size)?;
    let side = size as i32;
    let draw = |part| unsafe { DrawIconEx(bitmap.dc, 0, 0, icon, side, side, 0, None, part) };
    draw(DI_NORMAL).ok()?;
    let mut pixels = bitmap.pixels().to_vec();
    if pixels.iter().all(|pixel| pixel >> 24 == 0) {
        // An old icon has a mask instead of transparency. Drawn on white, the
        // mask is black where the icon is visible.
        let _ = unsafe { PatBlt(bitmap.dc, 0, 0, side, side, WHITENESS) };
        draw(DI_MASK).ok()?;
        for (pixel, mask) in pixels.iter_mut().zip(bitmap.pixels()) {
            let visible = mask & 0xFF == 0;
            *pixel = if visible { *pixel | OPAQUE } else { 0 };
        }
    }
    icon_picture(pixels, size, size)
}

/// `None` if nothing in the icon is visible.
fn icon_picture(mut pixels: Vec<u32>, width: u32, height: u32) -> Option<Picture> {
    // A colour brighter than its alpha means that it is not multiplied yet.
    if pixels.iter().any(|&pixel| exceeds_alpha(pixel)) {
        pixels
            .iter_mut()
            .for_each(|pixel| *pixel = premultiply(*pixel));
    }
    pixels.iter().any(|&pixel| pixel != 0).then_some(Picture {
        width,
        height,
        pixels,
    })
}

fn exceeds_alpha(pixel: u32) -> bool {
    let [alpha, colors @ ..] = pixel.to_be_bytes();
    colors.iter().any(|&color| color > alpha)
}

/// Multiplies the colours of a pixel by its alpha.
fn premultiply(pixel: u32) -> u32 {
    let [alpha, colors @ ..] = pixel.to_be_bytes();
    let [r, g, b] = colors.map(|color| ((color as u32 * alpha as u32 + 127) / 255) as u8);
    u32::from_be_bytes([alpha, r, g, b])
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::GENERIC_ALL;
    use windows::Win32::Graphics::Gdi::CreateBitmap;
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, HDESK, SetThreadDesktop,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::SetActiveWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, CreateWindowExW, DestroyWindow, SetWindowTextW, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn a_window_that_is_gone_does_no_harm() {
        let gone = Window {
            handle: 0,
            title: "Gone".into(),
            frame: RECT::default(),
            minimized: false,
        };
        assert!(picture(&gone, (100, 100)).is_none());
        assert!(icon(&gone, 32).is_none());
        assert!(!activate(&gone));
    }

    #[test]
    fn alt_tab_leaves_out_tools_and_owned_windows() {
        let (app, tool, inactive) = (WS_EX_APPWINDOW.0, WS_EX_TOOLWINDOW.0, WS_EX_NOACTIVATE.0);
        assert!(in_alt_tab(0, true));
        assert!(!in_alt_tab(0, false));
        assert!(!in_alt_tab(tool, true));
        assert!(!in_alt_tab(tool | app, true));
        assert!(!in_alt_tab(inactive, true));
        // A window that asks for a taskbar button is always there.
        assert!(in_alt_tab(inactive | app, true));
        assert!(in_alt_tab(app, false));
    }

    #[test]
    fn a_bubble_does_not_stand_for_its_window_but_a_dialog_does() {
        // On a desktop and a thread of its own, so it cannot take the focus of the
        // user or disturb another test.
        let name = HSTRING::from(format!("touchpad-test-{}", std::process::id()));
        let flags = DESKTOP_CONTROL_FLAGS(0);
        let desktop = unsafe { CreateDesktopW(&name, None, None, flags, GENERIC_ALL.0, None) };
        let desktop = desktop.unwrap().0 as isize;
        let result = thread::spawn(move || {
            unsafe { SetThreadDesktop(HDESK(desktop as _)) }.unwrap();
            check_bubble_and_dialog();
        })
        .join();
        let _ = unsafe { CloseDesktop(HDESK(desktop as _)) };
        result.unwrap();
    }

    fn check_bubble_and_dialog() {
        let window = |title: PCWSTR, owner: Option<HWND>| unsafe {
            let (style, none) = (WS_POPUP | WS_VISIBLE, WINDOW_EX_STYLE(0));
            let class = w!("Static");
            CreateWindowExW(
                none, class, title, style, 0, 0, 9, 9, owner, None, None, None,
            )
            .unwrap()
        };
        let main = window(w!("Main"), None);
        let popup = window(w!(""), Some(main));
        // It returns the window that was active before, and there may be none.
        let _ = unsafe { SetActiveWindow(popup) };
        assert_eq!(unsafe { GetLastActivePopup(main) }, popup);
        assert_eq!(representative(main), main);
        assert_eq!(representative(popup), main);

        unsafe { SetWindowTextW(popup, w!("Dialog")) }.unwrap();
        assert_eq!(representative(main), popup);
        unsafe { DestroyWindow(main) }.unwrap();
    }

    #[test]
    fn a_restored_frame_starts_beside_the_taskbar() {
        let monitor = rect(1920, 0, 3840, 1080);
        let work = rect(1980, 48, 3840, 1080);
        assert_eq!(
            from_work_area(rect(2000, 100, 2800, 700), monitor, work),
            rect(2060, 148, 2860, 748)
        );
    }

    #[test]
    fn the_crop_leaves_out_the_invisible_borders() {
        let window = rect(93, 100, 1107, 807);
        assert_eq!(
            crop(window, rect(100, 100, 1100, 800)),
            Some(rect(7, 0, 1007, 700))
        );
        // Never more than the window, because there are no pixels outside.
        assert_eq!(
            crop(window, rect(0, 0, 2000, 2000)),
            Some(rect(0, 0, 1014, 707))
        );
        assert_eq!(crop(window, rect(2000, 2000, 2100, 2100)), None);
    }

    #[test]
    fn a_picture_keeps_its_shape_and_never_grows() {
        assert_eq!(fit((2560, 1600), (1280, 800)), (1280, 800));
        assert_eq!(fit((2560, 1600), (1000, 1000)), (1000, 625));
        assert_eq!(fit((800, 600), (1000, 1000)), (800, 600));
        assert_eq!(fit((100, 1000), (500, 500)), (50, 500));
        assert_eq!(fit((10000, 1), (500, 500)), (500, 1));
    }

    #[test]
    fn a_smaller_picture_has_the_average_of_every_area() {
        // Red and blue halves, with a black border that the crop leaves out.
        let (red, blue) = (0x00FF_0000, 0x0000_00FF);
        let mut pixels = [0; 6 * 4];
        for row in [1, 2] {
            pixels[row * 6 + 1..][..4].copy_from_slice(&[red, red, blue, blue]);
        }
        let shrunk = |limit| cut_out(&pixels, 6, rect(1, 1, 5, 3), limit).unwrap();
        let full = shrunk((10, 10));
        assert_eq!((full.width, full.height), (4, 2));
        assert_eq!(full.pixels[..4], [red, red, blue, blue].map(|p| p | OPAQUE));
        assert_eq!(shrunk((2, 1)).pixels, [red | OPAQUE, blue | OPAQUE]);
        assert_eq!(shrunk((1, 1)).pixels, [0xFF80_0080]);

        // From 3 to 2 pixels, the one in the middle counts half for each side.
        let line = [0x0064_6464, 0x00C8_C8C8, 0x0064_6464];
        let two = cut_out(&line, 3, rect(0, 0, 3, 1), (2, 1)).unwrap();
        assert_eq!(two.pixels, [0xFF85_8585; 2]);
        let column = cut_out(&line, 1, rect(0, 0, 1, 3), (1, 2)).unwrap();
        assert_eq!(column.pixels, [0xFF85_8585; 2]);
    }

    #[test]
    fn a_black_picture_counts_as_none() {
        assert!(cut_out(&[OPAQUE; 16], 4, rect(0, 0, 4, 4), (2, 2)).is_none());
    }

    #[test]
    fn premultiply_scales_the_colours_by_alpha() {
        assert_eq!(premultiply(0x00FF_8040), 0);
        assert_eq!(premultiply(0xFFFF_8040), 0xFFFF_8040);
        assert_eq!(premultiply(0x80FF_8000), 0x8080_4000);
        assert!(exceeds_alpha(0x80FF_0000));
        assert!(!exceeds_alpha(0x8080_0000));
    }

    #[test]
    fn an_icon_without_alpha_gets_it_from_its_mask() {
        // Blue without alpha, visible only in the 16 by 16 pixels in the middle.
        let blue = [0x0000_00FFu32; 32 * 32];
        let mut mask = [[0xFFu8; 4]; 32];
        mask[8..24].fill([0xFF, 0, 0, 0xFF]);
        let icon = unsafe {
            let color = Owned::new(CreateBitmap(32, 32, 1, 32, Some(blue.as_ptr().cast())));
            let mask = Owned::new(CreateBitmap(32, 32, 1, 1, Some(mask.as_ptr().cast())));
            let info = ICONINFO {
                fIcon: true.into(),
                hbmMask: *mask,
                hbmColor: *color,
                ..Default::default()
            };
            Owned::new(CreateIconIndirect(&info).unwrap())
        };
        assert_eq!(icon_width(*icon), 32);
        let picture = draw_icon(*icon, 64).unwrap();
        let at = |x: usize, y: usize| picture.pixels[y * 64 + x];
        assert_eq!(at(32, 32), 0xFF00_00FF);
        assert_eq!(at(2, 2), 0);
        assert_eq!(at(60, 32), 0);
    }

    #[test]
    fn a_program_file_has_a_transparent_icon() {
        let windows = std::env::var_os("SystemRoot").unwrap();
        let picture = file_icon(&Path::new(&windows).join("explorer.exe"), 64).unwrap();
        assert!(picture.pixels.iter().any(|&pixel| pixel >= OPAQUE));
        assert!(picture.pixels.contains(&0));
        assert!(!picture.pixels.iter().any(|&pixel| exceeds_alpha(pixel)));
    }
}
