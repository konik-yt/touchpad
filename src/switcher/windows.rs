//! Finds the windows that the user can switch to, takes their pictures and
//! brings one to the front.

use std::iter::successors;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use std::{fs, slice, thread};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DWMWA_EXTENDED_FRAME_BOUNDS;
use windows::Win32::Graphics::Gdi::{
    BITMAP, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, GdiFlush, GetDC, GetObjectW, HALFTONE, HBITMAP, HDC, MONITOR_DEFAULTTONEAREST,
    MonitorFromRect, PatBlt, ReleaseDC, SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode,
    StretchBlt, WHITENESS,
};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::Packaging::Appx::{
    GetPackagePathByFullName, GetPackagesByPackageFamily,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, IsWindowEnabled, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    DI_MASK, DI_NORMAL, DrawIconEx, EnumChildWindows, EnumWindows, GA_ROOT, GA_ROOTOWNER,
    GCLP_HICON, GW_OWNER, GetAncestor, GetClassLongPtrW, GetForegroundWindow, GetIconInfo,
    GetLastActivePopup, GetShellWindow, GetWindow, GetWindowDisplayAffinity, GetWindowPlacement,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HICON, ICON_BIG,
    ICON_SMALL2, ICONINFO, IsIconic, IsWindow, PrivateExtractIconsW, SMTO_ABORTIFHUNG, SW_RESTORE,
    SendMessageTimeoutW, SetForegroundWindow, ShowWindowAsync, WDA_NONE, WINDOW_EX_STYLE,
    WINDOWPLACEMENT, WM_GETICON, WM_NULL, WPF_RESTORETOMAXIMIZED, WS_EX_APPWINDOW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, Owned, PCWSTR, PWSTR};

use crate::canvas::{Canvas, bitmap_info};
use crate::display;
use crate::foreground::{self, Program, dwm_attribute, ex_style, is_shown};

use super::Picture;
use super::thumbnail::Thumbnail;

/// Stops the walk through the owners of a window if they ever form a circle.
const MAX_CHAIN: usize = 64;
/// The alpha of a pixel that hides what is behind it.
const OPAQUE: u32 = 0xFF00_0000;
/// Describes a package from the Store.
const MANIFEST: &str = "AppxManifest.xml";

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

/// Calls `make` with the size and the pixels of a picture of the visible frame,
/// made smaller to fit into `limit` if needed. The alpha has no meaning. `None`
/// if the window protects its content or is empty, or if it is minimized and
/// Windows did not keep what was in it.
pub fn picture<T>(
    window: &Window,
    limit: (u32, u32),
    make: impl FnOnce(u32, u32, &[u32]) -> T,
) -> Option<T> {
    let hwnd = window.hwnd();
    if !can_capture(window.handle) {
        return None;
    }
    let minimized = unsafe { IsIconic(hwnd) }.as_bool();
    let picture = Thumbnail::new(hwnd, limit)
        .and_then(|thumbnail| thumbnail.picture())
        .filter(|picture| has_content(picture.pixels(), minimized))
        .or_else(|| (!minimized).then(|| copy(hwnd, limit)).flatten())?;
    // It may have started to block capture meanwhile.
    can_capture(window.handle).then(|| {
        let (width, height) = picture.size;
        make(width, height, picture.pixels())
    })
}

/// Whether a picture shows anything. A window that gives nothing is black. A
/// minimized window that Windows kept nothing of can also be plain white.
pub fn has_content(pixels: &[u32], minimized: bool) -> bool {
    let color = |pixel: u32| pixel & !OPAQUE;
    let empty = pixels.first().map_or(0, |&first| color(first));
    pixels
        .iter()
        .any(|&pixel| color(pixel) != if minimized { empty } else { 0 })
}

/// A copy of the window itself, which the program may have to help with. This is
/// for when there is no thumbnail.
fn copy(hwnd: HWND, limit: (u32, u32)) -> Option<Dib> {
    // PrintWindow would wait for a window that hangs, so it has to answer first.
    ask(hwnd, WM_NULL, 0, 200)?;
    // The window may have moved since it was listed, so its frame is read again.
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    let crop = crop(rect, visible_frame(hwnd))?;
    let size = |rect: RECT| {
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        (width as u32, height as u32)
    };
    let (width, height) = size(rect);
    // The bitmap in GDI memory keeps a large window out of this process's memory.
    let whole = Ddb::new(width, height)?;
    if !print_window(hwnd, &whole) {
        return None;
    }
    let (width, height) = fit(size(crop), limit);
    let picture = Dib::new(width, height)?;
    picture.copy(&whole, crop)?;
    has_content(picture.pixels(), false).then_some(picture)
}

/// Draws a window into a bitmap of its size.
pub fn print_window(hwnd: HWND, bitmap: &Ddb) -> bool {
    // Without this flag, windows that draw with the GPU stay black.
    const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
    unsafe { PrintWindow(hwnd, bitmap.dc, PW_RENDERFULLCONTENT) }.as_bool()
}

/// The icon of the window, or of its program, about `size` pixels wide.
/// Avoids Shell COM (`IShellItemImageFactory`), which permanently loads ~22 MB
/// of Windows Storage/Shell DLLs into the process.
pub fn icon(window: &Window, size: u32) -> Option<Picture> {
    let hwnd = window.hwnd();
    let target = uwp_child(hwnd).unwrap_or(hwnd);
    let program = foreground::owner(target).or_else(|| foreground::owner(hwnd));
    // A minimized Store app is not in its window, which leaves only its host.
    if program.as_ref().is_some_and(hosts_store_apps)
        && let Some(icon) = hosted_icon(hwnd, size)
    {
        return Some(icon);
    }

    let own = own_icon(hwnd).or_else(|| (target != hwnd).then(|| own_icon(target)).flatten());
    let from_window = || own.and_then(|(icon, _)| draw_icon(icon, size));
    let from_file = || {
        let path = &program.as_ref()?.path;
        store_icon(path, size).or_else(|| file_icon(path, size))
    };

    // The icon of a window is often only 32 pixels wide, and the file has a
    // sharper one. But the file of a program like Python has the wrong icon.
    let sharp = own.is_some_and(|(_, width)| width >= size);
    if sharp || program.as_ref().is_some_and(|p| runs_others(&p.name())) {
        from_window().or_else(from_file)
    } else {
        from_file().or_else(from_window)
    }
}

fn hosts_store_apps(program: &Program) -> bool {
    let name = program.name();
    name.eq_ignore_ascii_case("ApplicationFrameHost.exe")
}

/// For Store apps hosted inside `ApplicationFrameHost.exe`, finds the child
/// window owned by the actual app process so its executable icon can be read.
fn uwp_child(hwnd: HWND) -> Option<HWND> {
    let owner = foreground::owner(hwnd)?;
    if !hosts_store_apps(&owner) {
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
pub fn activate(window: isize) -> bool {
    let hwnd = HWND(window as _);
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return false;
    }
    let target = to_bring_forward(hwnd);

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

/// The window that goes to the front for this one. An open dialog blocks the
/// window that owns it, so the dialog goes in front. Other popups, such as a
/// search box, leave the window enabled.
fn to_bring_forward(hwnd: HWND) -> HWND {
    let is_blocked = !unsafe { IsWindowEnabled(hwnd) }.as_bool();
    with_owners(last_popup(hwnd))
        .take_while(|&window| window != hwnd)
        .find(|&window| is_blocked && is_shown(window))
        .unwrap_or(hwnd)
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

/// The title. Windows keeps a copy of it, so this never waits for the program.
fn title(hwnd: HWND) -> Option<String> {
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    let mut text = vec![0u16; length as usize + 1];
    let length = unsafe { GetWindowTextW(hwnd, &mut text) };
    (length > 0).then(|| String::from_utf16_lossy(&text[..length as usize]))
}

/// The frame on screen, without the invisible borders.
fn visible_frame(hwnd: HWND) -> RECT {
    unsafe { dwm_attribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS) }.unwrap_or_else(|| {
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
    let monitor = unsafe { MonitorFromRect(&normal, MONITOR_DEFAULTTONEAREST) };
    let screen = display::info(monitor).unwrap_or_default();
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
pub struct Ddb {
    dc: HDC,
    /// Freed after `drop` deletes `dc`.
    _bitmap: Owned<HBITMAP>,
}

impl Ddb {
    pub fn new(width: u32, height: u32) -> Option<Self> {
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(screen, width as i32, height as i32);
            let ddb = Self {
                dc: CreateCompatibleDC(Some(screen)),
                _bitmap: Owned::new(bitmap),
            };
            ReleaseDC(None, screen);
            if ddb.dc.is_invalid() || ddb._bitmap.is_invalid() {
                return None;
            }
            SelectObject(ddb.dc, (*ddb._bitmap).into());
            Some(ddb)
        }
    }
}

impl Drop for Ddb {
    fn drop(&mut self) {
        let _ = unsafe { DeleteDC(self.dc) };
    }
}

/// A bitmap in memory that Windows can draw on.
pub struct Dib {
    pub dc: HDC,
    /// Freed after `drop` has deleted the DC that uses it.
    _bitmap: Owned<HBITMAP>,
    pub pixels: *mut u32,
    pub size: (u32, u32),
}

// Safety: Windows lets any thread use these, one at a time.
unsafe impl Send for Dib {}

impl Dib {
    pub fn new(width: u32, height: u32) -> Option<Self> {
        let mut memory = null_mut();
        let info = bitmap_info(width as i32, height as i32);
        unsafe {
            let bitmap =
                CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut memory, None, 0).ok()?;
            let dib = Self {
                dc: CreateCompatibleDC(None),
                _bitmap: Owned::new(bitmap),
                pixels: memory.cast(),
                size: (width, height),
            };
            // Windows runs out of these when a program leaks them.
            if dib.pixels.is_null() || dib.dc.is_invalid() {
                return None;
            }
            SelectObject(dib.dc, (*dib._bitmap).into());
            Some(dib)
        }
    }

    /// Copies a part of a bitmap, and makes it as large as this one.
    pub fn copy(&self, from: &Ddb, part: RECT) -> Option<()> {
        let (width, height) = (self.size.0 as i32, self.size.1 as i32);
        let (x, y) = (part.left, part.top);
        let (part_w, part_h) = (part.right - x, part.bottom - y);
        let from = Some(from.dc);
        unsafe {
            if (part_w, part_h) == (width, height) {
                return BitBlt(self.dc, 0, 0, width, height, from, x, y, SRCCOPY).ok();
            }
            SetStretchBltMode(self.dc, HALFTONE);
            let _ = SetBrushOrgEx(self.dc, 0, 0, None);
            StretchBlt(
                self.dc, 0, 0, width, height, from, x, y, part_w, part_h, SRCCOPY,
            )
            .as_bool()
            .then_some(())
        }
    }

    pub fn pixels(&self) -> &[u32] {
        let length = self.size.0 as usize * self.size.1 as usize;
        unsafe {
            // Windows may still have drawing to do.
            let _ = GdiFlush();
            slice::from_raw_parts(self.pixels, length)
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        let _ = unsafe { DeleteDC(self.dc) };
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

/// Whether a window lets its content be captured.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Capture {
    Allowed,
    Blocked,
    /// Windows does not say. The window is gone, or is inside another one.
    Unreadable,
}

pub fn capture(window: isize) -> Capture {
    let mut protection = 0;
    match unsafe { GetWindowDisplayAffinity(HWND(window as _), &mut protection) } {
        Ok(()) if protection == WDA_NONE.0 => Capture::Allowed,
        Ok(()) => Capture::Blocked,
        Err(_) => Capture::Unreadable,
    }
}

/// Whether a window surely lets its content be captured. False for a window that
/// is gone.
pub fn can_capture(window: isize) -> bool {
    capture(window) == Capture::Allowed
}

/// Which windows of the open deck block capture, by their place in its list.
/// One that has blocked it stays so until the deck closes, so no picture of
/// it comes back. A window that is gone counts too, as it cannot be asked.
pub struct Blocked(Vec<bool>);

impl Blocked {
    /// Notes the windows that block it as the deck opens. They get no pictures.
    pub fn new(windows: &[Window], can_capture: impl Fn(isize) -> bool) -> Self {
        Self(windows.iter().map(|w| !can_capture(w.handle)).collect())
    }

    /// The windows that have started to block it since the last look.
    pub fn newly(&mut self, windows: &[Window], can_capture: impl Fn(isize) -> bool) -> Vec<usize> {
        let mut newly = Vec::new();
        for (index, (blocked, window)) in self.0.iter_mut().zip(windows).enumerate() {
            if !*blocked && !can_capture(window.handle) {
                *blocked = true;
                newly.push(index);
            }
        }
        newly
    }

    pub fn has(&self, index: usize) -> bool {
        self.0.get(index) == Some(&true)
    }
}

/// The process and the thread that own a window, which tell windows apart when
/// Windows gives the handle of a closed one to a new one.
pub fn owner(window: isize) -> Option<(u32, u32)> {
    let mut process = 0;
    let thread = unsafe { GetWindowThreadProcessId(HWND(window as _), Some(&mut process)) };
    (thread != 0).then_some((process, thread))
}

/// The size that fits into `limit` with the same shape, but never a larger one.
pub fn fit((width, height): (u32, u32), limit: (u32, u32)) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let scale = (f64::from(limit.0) / w)
        .min(f64::from(limit.1) / h)
        .min(1.0);
    let side = |length: f64| ((length * scale).round() as u32).max(1);
    (side(w), side(h))
}

/// Whether a program only runs others, so its file does not have their icon.
fn runs_others(program: &str) -> bool {
    let program = program.to_lowercase();
    program.starts_with("java") || program.starts_with("python")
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
    let mut bitmap = BITMAP::default();
    let size = size_of::<BITMAP>() as i32;
    unsafe { GetObjectW((*mask).into(), size, Some((&raw mut bitmap).cast())) };
    bitmap.bmWidth as u32
}

/// The icon of an app from the Store. Its program file often has only a small one.
fn store_icon(program: &Path, size: u32) -> Option<Picture> {
    let name = program.file_name()?.to_str()?;
    // Looking only at the path keeps this free for every other program.
    let is_package = |folder: &&Path| {
        let parent = folder.parent().and_then(Path::file_name);
        parent.is_some_and(|name| name.eq_ignore_ascii_case("WindowsApps"))
    };
    let folder = program.ancestors().skip(1).find(is_package)?;
    let icon = package_icon(folder, &format!("{name}\""), size)?;
    // A small one is no better than that of the window or the program file.
    (icon.1 >= size.min(256)).then_some(icon.0)
}

/// The icon of the Store app that a window of the host belongs to.
fn hosted_icon(hwnd: HWND, size: u32) -> Option<Picture> {
    let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(hwnd) }.ok()?;
    let id = unsafe { store.GetValue(&PKEY_AppUserModel_ID) }.ok()?;
    let id = id.to_string();
    let (family, app) = id.split_once('!')?;
    let icon = package_icon(&package_folder(family)?, &format!("Id=\"{app}\""), size)?;
    Some(icon.0)
}

/// Where an installed package is, from the name of its family.
fn package_folder(family: &str) -> Option<PathBuf> {
    let family = HSTRING::from(family);
    let (mut count, mut length) = (0, 0);
    // The first call only asks for the sizes, and reports that as an error.
    let _ = unsafe { GetPackagesByPackageFamily(&family, &mut count, None, &mut length, None) };
    let mut names = vec![PWSTR::null(); count as usize];
    let mut text = vec![0; length as usize];
    let (start, buffer) = (names.as_mut_ptr(), PWSTR(text.as_mut_ptr()));
    unsafe {
        let found =
            GetPackagesByPackageFamily(&family, &mut count, Some(start), &mut length, Some(buffer));
        found.ok().ok()?;
    }
    let name = names.get(..count as usize)?.first()?;
    let mut path = [0; 1024];
    let mut length = path.len() as u32;
    let buffer = Some(PWSTR(path.as_mut_ptr()));
    let found = unsafe { GetPackagePathByFullName(PCWSTR(name.0), &mut length, buffer) };
    found.ok().ok()?;
    // The length counts the zero at the end.
    let path = path.get(..length.checked_sub(1)? as usize)?;
    Some(String::from_utf16(path).ok()?.into())
}

/// The icon of the app in a package whose entry in the manifest has `key`, and
/// the width of its file.
fn package_icon(folder: &Path, key: &str, size: u32) -> Option<(Picture, u32)> {
    let manifest = fs::read_to_string(folder.join(MANIFEST)).ok()?;
    let logo = folder.join(logo(&manifest, key)?);
    let stem = logo.file_stem()?.to_str()?.to_lowercase();
    let files = fs::read_dir(logo.parent()?).ok()?.flatten();
    // Few apps have an icon that is larger than 256 pixels.
    let least = size.min(256);
    // The smallest that is large enough, or else the largest.
    let rank = |side: u32, plain: bool| (least.saturating_sub(side), !plain, side);
    let (_, side, path) = files
        .filter_map(|file| {
            let name = file.file_name().to_str()?.to_lowercase();
            let end = name.strip_prefix(&stem)?;
            let (side, plain) = logo_variant(end)?;
            Some((rank(side, plain), side, file.path()))
        })
        .min()?;
    let canvas = Canvas::from_file(&path, size as i32)?;
    Some((icon_picture(canvas.pixels().to_vec(), size, size)?, side))
}

/// The path of the logo of an app in the manifest of its package. The entry of
/// the app has `key`, or else it is the first.
fn logo(manifest: &str, key: &str) -> Option<PathBuf> {
    let key = key.to_lowercase();
    // This leaves out `<Applications>`, which has them all.
    let apps = || {
        let parts = manifest.split("<Application").skip(1);
        parts.filter(|part| part.starts_with(char::is_whitespace))
    };
    let runs = |app: &&str| {
        let tag = app.split('>').next().unwrap_or_default();
        let tag = tag.to_lowercase();
        // The name of another program can end in the same letters.
        let starts = |(at, _)| tag[..at].ends_with([' ', '\t', '\r', '\n', '"', '/', '\\']);
        tag.match_indices(&key).any(starts)
    };
    let app = apps().find(runs).or_else(|| apps().next())?;
    let (_, value) = app.split_once("Square44x44Logo=\"")?;
    Some(value.split_once('"')?.0.into())
}

/// The width of a logo, and whether it has no plate behind it, from the end of
/// its file name. `None` if it has no width or is for another theme.
fn logo_variant(end: &str) -> Option<(u32, bool)> {
    if !end.starts_with('.')
        || !end.ends_with(".png")
        || end.contains("contrast-")
        || end.contains("light")
    {
        return None;
    }
    let (_, side) = end.split_once("targetsize-")?;
    let digits = side.split(|c: char| !c.is_ascii_digit()).next()?;
    Some((digits.parse().ok()?, end.contains("altform-unplated")))
}

/// The first icon in a program file.
pub fn file_icon(path: &Path, size: u32) -> Option<Picture> {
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
    use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetActiveWindow};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, CreateWindowExW, DestroyWindow, SetWindowDisplayAffinity,
        SetWindowTextW, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WS_POPUP, WS_VISIBLE,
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
    fn a_window_that_blocks_capture_cannot_be_captured() {
        // It is never shown, so it cannot take the focus.
        let window = unsafe {
            let (class, none) = (w!("Static"), WINDOW_EX_STYLE(0));
            CreateWindowExW(
                none, class, None, WS_POPUP, 0, 0, 9, 9, None, None, None, None,
            )
        }
        .unwrap();
        let handle = window.0 as isize;
        assert!(can_capture(handle));
        // Windows allows this only while it composes the desktop, which a build
        // server may not do. There is then no protected window to test with.
        if let Err(e) = unsafe { SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE) } {
            println!("This desktop cannot protect a window: {e}");
            unsafe { DestroyWindow(window) }.unwrap();
            return;
        }
        assert_eq!(capture(handle), Capture::Blocked);
        assert!(!can_capture(handle));
        unsafe { SetWindowDisplayAffinity(window, WDA_MONITOR) }.unwrap();
        assert!(!can_capture(handle));
        unsafe { SetWindowDisplayAffinity(window, WDA_NONE) }.unwrap();
        assert!(can_capture(handle));
        assert!(owner(handle).is_some());
        unsafe { DestroyWindow(window) }.unwrap();
        assert_eq!(capture(handle), Capture::Unreadable);
        assert!(!can_capture(handle));
        assert_eq!(owner(handle), None);
    }

    #[test]
    fn a_window_that_starts_to_block_capture_is_named_once_and_stays_blocked() {
        let windows: Vec<_> = (1..=3)
            .map(|handle| Window {
                handle,
                title: String::new(),
                frame: rect(0, 0, 1, 1),
                minimized: false,
            })
            .collect();
        // The third blocks capture from the start, and the second starts to.
        let mut blocked = Blocked::new(&windows, |window| window != 3);
        assert!(blocked.newly(&windows, |window| window != 3).is_empty());
        assert_eq!(blocked.newly(&windows, |window| window == 1), [1]);
        assert!(blocked.newly(&windows, |_| true).is_empty());
        assert!(!blocked.has(0) && blocked.has(1) && blocked.has(2));
    }

    #[test]
    fn a_window_that_is_gone_does_no_harm() {
        let gone = Window {
            handle: 0,
            title: "Gone".into(),
            frame: RECT::default(),
            minimized: false,
        };
        assert!(picture(&gone, (100, 100), |_, _, _| ()).is_none());
        assert!(icon(&gone, 32).is_none());
        assert!(!activate(gone.handle));
    }

    #[test]
    fn an_empty_picture_is_told_from_one_with_content() {
        assert!(!has_content(&[], false));
        // The alpha has no meaning.
        assert!(!has_content(&[0, OPAQUE], false));
        assert!(has_content(&[0, 1], false) && has_content(&[0, 1], true));
        // An open window can be all white, but a minimized one is then empty.
        assert!(has_content(&[OPAQUE | 0xFF_FFFF; 4], false));
        assert!(!has_content(&[OPAQUE | 0xFF_FFFF; 4], true));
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
        // The popup leaves the window enabled, so the window itself comes forward.
        assert_eq!(to_bring_forward(main), main);

        unsafe { SetWindowTextW(popup, w!("Dialog")) }.unwrap();
        assert_eq!(representative(main), popup);
        // A dialog blocks its owner, so switching to the owner shows the dialog.
        let _ = unsafe { EnableWindow(main, false) };
        assert_eq!(to_bring_forward(main), popup);
        assert_eq!(to_bring_forward(popup), popup);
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
    fn a_store_app_has_the_sharp_icon_from_its_package() {
        let temp = std::env::temp_dir().join(format!("touchpad-icon-{}", std::process::id()));
        let folder = temp.join("WindowsApps").join("Package");
        let assets = folder.join("Assets");
        fs::create_dir_all(&assets).unwrap();
        let manifest = r#"<Applications><Application
            Id="A" Executable="NotMain.exe"><uap:VisualElements
            Square44x44Logo="Assets\Other.png"/></Application>
            <Application Id="B" Executable="App\Main.exe"><uap:VisualElements
            Square44x44Logo="Assets\Logo.png"/></Application></Applications>"#;
        fs::write(folder.join("AppxManifest.xml"), manifest).unwrap();
        let png = include_bytes!("../../assets/settings.png");
        for name in ["Logo.png", "Logo.targetsize-256_altform-unplated.png"] {
            fs::write(assets.join(name), png).unwrap();
        }
        let program = folder.join("App").join("main.exe");
        let picture = store_icon(&program, 64);
        fs::rename(
            assets.join("Logo.targetsize-256_altform-unplated.png"),
            assets.join("Logo.targetsize-48.png"),
        )
        .unwrap();
        let small = store_icon(&program, 64);
        let hosted = package_icon(&folder, "Id=\"B\"", 64);
        fs::remove_dir_all(&temp).unwrap();
        assert!(small.is_none());
        assert_eq!(hosted.unwrap().1, 48);
        let picture = picture.unwrap();
        assert_eq!((picture.width, picture.height), (64, 64));

        assert_eq!(
            logo(manifest, "NOTMAIN.exe\""),
            Some(r"Assets\Other.png".into())
        );
        assert_eq!(logo(manifest, "Id=\"B\""), Some(r"Assets\Logo.png".into()));
        assert_eq!(package_folder("no such family"), None);
        assert_eq!(logo("<Package/>", "main.exe"), None);
        let program = std::env::current_exe().unwrap();
        assert!(store_icon(&program, 64).is_none());
    }

    #[test]
    fn a_logo_for_another_theme_is_not_used() {
        let plain = ".targetsize-256_altform-unplated.png";
        assert_eq!(logo_variant(plain), Some((256, true)));
        let swapped = ".altform-unplated_targetsize-48.png";
        assert_eq!(logo_variant(swapped), Some((48, true)));
        assert_eq!(logo_variant(".targetsize-32.png"), Some((32, false)));
        for other in [
            ".png",
            ".scale-200.png",
            "list.targetsize-256.png",
            ".targetsize-256.svg",
            ".targetsize-256_altform-lightunplated.png",
            ".targetsize-256_altform-unplated_contrast-black.png",
        ] {
            assert_eq!(logo_variant(other), None, "{other}");
        }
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
