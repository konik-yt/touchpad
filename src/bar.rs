//! The on-screen bar that shows the volume or brightness during a slide.

use std::cell::RefCell;
use std::sync::mpsc;
use std::thread;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, SelectObject,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

use crate::canvas::{Canvas, Rect};
use crate::gesture::Edge;

/// How long the bar stays after the finger lifts.
const LINGER_MS: u32 = 1000;
const HIDE_TIMER: usize = 1;

const WM_BEGIN: u32 = WM_APP;
const WM_LEVEL: u32 = WM_APP + 1;
const WM_END: u32 = WM_APP + 2;

/// Sizes in pixels at 100% scaling.
const LONG: f32 = 224.0;
const SHORT: f32 = 48.0;
const MARGIN: f32 = 24.0;
/// Clears the taskbar, which covers the bar if it hides automatically.
const BOTTOM_MARGIN: f32 = 72.0;

const BACKGROUND: u32 = 0xF0_20_20_20;
const TRACK: u32 = 0x40_FF_FF_FF;
const FOREGROUND: u32 = 0xFF_FF_FF_FF;

/// The device whose level the bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Volume,
    Laptop,
    External,
}

const SOURCES: [Source; 3] = [Source::Volume, Source::Laptop, Source::External];
const NO_SOURCE: isize = -1;

/// Sends updates to the bar's own thread, so drawing never delays a gesture.
#[derive(Clone, Copy)]
pub struct Bar {
    window: isize,
}

impl Bar {
    pub fn spawn() -> Self {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            match create_window() {
                Ok(window) => sender.send(window.0 as isize).unwrap(),
                Err(e) => {
                    eprintln!("The level bar is not available: {e}");
                    return;
                }
            }
            let mut message = MSG::default();
            while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
                unsafe { DispatchMessageW(&message) };
            }
        });
        // Zero makes every update a message to no window.
        Self {
            window: receiver.recv().unwrap_or(0),
        }
    }

    /// Starts a slide. Only levels from `source` appear until the next one.
    pub fn begin(&self, edge: Edge, source: Option<Source>) {
        self.post(WM_BEGIN, edge as usize, source);
    }

    pub fn level(&self, source: Source, level: f64) {
        self.post(WM_LEVEL, (level * 100.0).round() as usize, Some(source));
    }

    pub fn end(&self) {
        self.post(WM_END, 0, None);
    }

    fn post(&self, message: u32, value: usize, source: Option<Source>) {
        if self.window != 0 {
            let window = HWND(self.window as _);
            let source = LPARAM(source.map_or(NO_SOURCE, |s| s as isize));
            let _ = unsafe { PostMessageW(Some(window), message, WPARAM(value), source) };
        }
    }
}

struct State {
    edge: Edge,
    source: Option<Source>,
    sliding: bool,
    /// The percentage on screen, or `None` while the bar is hidden.
    shown: Option<usize>,
}

thread_local! {
    static STATE: RefCell<State> = const {
        RefCell::new(State {
            edge: Edge::Left,
            source: None,
            sliding: false,
            shown: None,
        })
    };
}

fn create_window() -> Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        lpszClassName: w!("TouchpadLevelBar"),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&class);
        CreateWindowExW(
            // Never takes focus or clicks, and stays out of Alt+Tab.
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.lpszClassName,
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
    }
}

extern "system" fn on_message(
    window: HWND,
    message: u32,
    value: WPARAM,
    source: LPARAM,
) -> LRESULT {
    match message {
        WM_BEGIN => STATE.with_borrow_mut(|state| {
            state.edge = [Edge::Left, Edge::Right, Edge::Bottom][value.0];
            state.source = SOURCES.into_iter().find(|&s| s as isize == source.0);
            state.sliding = true;
            state.shown = None;
            let _ = unsafe { KillTimer(Some(window), HIDE_TIMER) };
        }),
        WM_LEVEL => STATE.with_borrow_mut(|state| {
            let Some(shown) = state.source.filter(|&s| s as isize == source.0) else {
                return;
            };
            if state.shown != Some(value.0) {
                state.shown = Some(value.0);
                if let Err(e) = show(window, state.edge, shown, value.0) {
                    eprintln!("The level bar could not be drawn: {e}");
                }
            }
            // A slow monitor can still report after the finger lifts.
            if !state.sliding {
                unsafe { SetTimer(Some(window), HIDE_TIMER, LINGER_MS, None) };
            }
        }),
        WM_END => STATE.with_borrow_mut(|state| {
            state.sliding = false;
            unsafe { SetTimer(Some(window), HIDE_TIMER, LINGER_MS, None) };
        }),
        WM_TIMER => STATE.with_borrow_mut(|state| {
            state.shown = None;
            unsafe {
                let _ = KillTimer(Some(window), HIDE_TIMER);
                let _ = ShowWindow(window, SW_HIDE);
            }
        }),
        _ => return unsafe { DefWindowProcW(window, message, value, source) },
    }
    LRESULT(0)
}

/// Draws the bar on the screen that has the cursor.
fn show(window: HWND, edge: Edge, source: Source, percent: usize) -> Result<()> {
    let (area, scale) = screen()?;
    let canvas = draw(edge, source, percent, scale);
    let (w, h) = (canvas.width, canvas.height);
    let margin = (MARGIN * scale) as i32;
    let position = match edge {
        Edge::Left => (area.left + margin, (area.top + area.bottom - h) / 2),
        Edge::Right => (area.right - margin - w, (area.top + area.bottom - h) / 2),
        Edge::Bottom => (
            (area.left + area.right - w) / 2,
            area.bottom - (BOTTOM_MARGIN * scale) as i32 - h,
        ),
    };
    present(window, &canvas, position)?;
    unsafe {
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    }
}

/// Returns the area without the taskbar, and the scaling.
fn screen() -> Result<(RECT, f32)> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut unused) = (96, 96);
    unsafe {
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor)?;
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(monitor, &mut info).ok()?;
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused)?;
    }
    Ok((info.rcWork, dpi as f32 / 96.0))
}

fn draw(edge: Edge, source: Source, percent: usize, scale: f32) -> Canvas {
    let vertical = edge != Edge::Bottom;
    let (w, h) = if vertical {
        (SHORT, LONG)
    } else {
        (LONG, SHORT)
    };
    let mut canvas = Canvas::new((w * scale).round() as i32, (h * scale).round() as i32);
    let rect = |x: f32, y: f32, w: f32, h: f32| Rect {
        x: x * scale,
        y: y * scale,
        w: w * scale,
        h: h * scale,
    };
    let filled = percent.min(100) as f32 / 100.0;

    canvas.fill(rect(0.0, 0.0, w, h), 12.0 * scale, BACKGROUND);
    let (number, icon, track, fill) = if vertical {
        let length = LONG - 88.0;
        let level = length * filled;
        (
            rect(0.0, 6.0, SHORT, 32.0),
            rect(0.0, LONG - 42.0, SHORT, 36.0),
            rect(21.0, 42.0, 6.0, length),
            rect(21.0, 42.0 + length - level, 6.0, level),
        )
    } else {
        let length = LONG - 96.0;
        (
            rect(LONG - 48.0, 0.0, 44.0, SHORT),
            rect(6.0, 0.0, 36.0, SHORT),
            rect(46.0, 21.0, length, 6.0),
            rect(46.0, 21.0, length * filled, 6.0),
        )
    };
    canvas.fill(track, 3.0 * scale, TRACK);
    if percent > 0 {
        canvas.fill(fill, 3.0 * scale, FOREGROUND);
    }
    let glyph = match source {
        Source::Volume if percent == 0 => "\u{E74F}",
        Source::Volume => "\u{E767}",
        Source::Laptop | Source::External => "\u{E706}",
    };
    let text = w!("Segoe UI");
    let icons = w!("Segoe MDL2 Assets");
    canvas.text(
        &format!("{percent}%"),
        text,
        13.0 * scale,
        number,
        FOREGROUND,
    );
    canvas.text(glyph, icons, 18.0 * scale, icon, FOREGROUND);
    canvas
}

/// Copies the canvas to the window, including its transparency.
fn present(window: HWND, canvas: &Canvas, (x, y): (i32, i32)) -> Result<()> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: canvas.width,
            // Negative means the first row is at the top.
            biHeight: -canvas.height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
        ..Default::default()
    };
    let size = SIZE {
        cx: canvas.width,
        cy: canvas.height,
    };
    let pixels = canvas.pixels();
    unsafe {
        let mut memory = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut memory, None, 0)?;
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), memory.cast(), pixels.len());
        let dc = CreateCompatibleDC(None);
        let previous = SelectObject(dc, bitmap.into());
        let result = UpdateLayeredWindow(
            window,
            None,
            Some(&POINT { x, y }),
            Some(&size),
            Some(dc),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(dc, previous);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bitmap.into());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes pictures of the bar to `target/preview` for a person to look at.
    #[test]
    #[ignore = "writes files"]
    fn preview() {
        std::fs::create_dir_all("target/preview").unwrap();
        for (name, edge, source, percent, scale) in [
            ("left", Edge::Left, Source::Volume, 64, 1.0),
            ("mute", Edge::Left, Source::Volume, 0, 1.5),
            ("right", Edge::Right, Source::Laptop, 100, 1.5),
            ("bottom", Edge::Bottom, Source::Volume, 30, 2.0),
        ] {
            let canvas = draw(edge, source, percent, scale);
            let bytes: Vec<u8> = canvas
                .pixels()
                .iter()
                .flat_map(|p| p.to_le_bytes())
                .collect();
            let size = format!("{name}-{}x{}.bgra", canvas.width, canvas.height);
            std::fs::write(format!("target/preview/{size}"), bytes).unwrap();
        }
    }
}
