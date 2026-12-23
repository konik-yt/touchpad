//! The on-screen bar that shows the volume, brightness or video position during a slide.
//! It also says when there is no track to skip to.

use std::cell::RefCell;
use std::sync::mpsc;
use std::thread;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

use crate::canvas::{Align, Canvas, Rect, Style};
use crate::gesture::Edge;

/// How long the bar stays after the finger lifts.
const LINGER_MS: u32 = 1000;
const HIDE_TIMER: usize = 1;

const WM_BEGIN: u32 = WM_APP;
const WM_LEVEL: u32 = WM_APP + 1;
const WM_END: u32 = WM_APP + 2;

/// Sizes in pixels at 100% scaling.
const LONG: f32 = 224.0;
/// Leaves room for the time next to a horizontal bar.
const LONG_VIDEO: f32 = 360.0;
/// Fits "No previous track" next to its icon.
const LONG_MESSAGE: f32 = 172.0;
const SHORT: f32 = 48.0;
const MARGIN: f32 = 24.0;
/// Clears the taskbar, which covers the bar if it hides automatically.
const BOTTOM_MARGIN: f32 = 72.0;

const BACKGROUND: u32 = 0xF0_20_20_20;
const TRACK: u32 = 0x40_FF_FF_FF;
const FOREGROUND: u32 = 0xFF_FF_FF_FF;

/// What the bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Volume,
    Laptop,
    External,
    Video,
    /// A message instead of a level. The value is 1 for next and 0 for previous.
    NoTrack,
}

const SOURCES: [Source; 5] = [
    Source::Volume,
    Source::Laptop,
    Source::External,
    Source::Video,
    Source::NoTrack,
];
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

    /// Shows the position in a video. Both values are in seconds.
    pub fn time(&self, position: f64, length: f64) {
        let value = pack(position as u32, length as u32);
        self.post(WM_LEVEL, value, Some(Source::Video));
    }

    /// Says that there is no next track, or no previous one.
    pub fn no_track(&self, forward: bool) {
        self.post(WM_LEVEL, forward.into(), Some(Source::NoTrack));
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

/// Fits a position and a length into the one value a message carries.
fn pack(position: u32, length: u32) -> usize {
    (position as usize) << 32 | length as usize
}

fn unpack(value: usize) -> (u32, u32) {
    ((value >> 32) as u32, value as u32)
}

/// Formats seconds as `4:05` or `1:04:05`.
fn clock(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

struct State {
    edge: Edge,
    source: Option<Source>,
    sliding: bool,
    /// The value on screen, a percentage or a packed time, or `None` while the bar is hidden.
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
            state.edge = [Edge::Left, Edge::Right, Edge::Bottom, Edge::Top][value.0];
            state.source = SOURCES.into_iter().find(|&s| s as isize == source.0);
            state.sliding = true;
            state.shown = None;
            let _ = unsafe { KillTimer(Some(window), HIDE_TIMER) };
            // These slides may show nothing, so the bar of the slide before
            // must not stay. The others draw over it at once.
            if matches!(state.source, None | Some(Source::Video | Source::NoTrack)) {
                let _ = unsafe { ShowWindow(window, SW_HIDE) };
            }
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
fn show(window: HWND, edge: Edge, source: Source, value: usize) -> Result<()> {
    let (area, scale) = screen()?;
    let canvas = if source == Source::NoTrack {
        draw_no_track(value == 1, scale)
    } else {
        draw(edge, source, value, scale)
    };
    let (w, h) = (canvas.width, canvas.height);
    let margin = (MARGIN * scale) as i32;
    let position = match edge {
        Edge::Left => (area.left + margin, (area.top + area.bottom - h) / 2),
        Edge::Right => (area.right - margin - w, (area.top + area.bottom - h) / 2),
        Edge::Bottom => (
            (area.left + area.right - w) / 2,
            area.bottom - (BOTTOM_MARGIN * scale) as i32 - h,
        ),
        Edge::Top => ((area.left + area.right - w) / 2, area.top + margin),
    };
    let (x, y) = position;
    canvas.show_on(window, Some(POINT { x, y }))?;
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

fn draw(edge: Edge, source: Source, value: usize, scale: f32) -> Canvas {
    let vertical = !edge.is_level();
    let video = source == Source::Video;
    let (filled, label) = if video {
        let (position, length) = unpack(value);
        let label = if vertical {
            clock(position)
        } else {
            format!("{} / {}", clock(position), clock(length))
        };
        (position as f32 / length.max(1) as f32, label)
    } else {
        (value as f32 / 100.0, format!("{value}%"))
    };
    let filled = filled.min(1.0);
    let long = if video && !vertical { LONG_VIDEO } else { LONG };
    let (w, h) = if vertical {
        (SHORT, long)
    } else {
        (long, SHORT)
    };
    let mut canvas = Canvas::new((w * scale).round() as i32, (h * scale).round() as i32);
    let rect = |x: f32, y: f32, w: f32, h: f32| Rect {
        x: x * scale,
        y: y * scale,
        w: w * scale,
        h: h * scale,
    };

    canvas.fill(rect(0.0, 0.0, w, h), 12.0 * scale, BACKGROUND);
    let (number, icon, track, fill) = if vertical {
        let length = long - 88.0;
        let level = length * filled;
        (
            rect(0.0, 6.0, SHORT, 32.0),
            rect(0.0, long - 42.0, SHORT, 36.0),
            rect(21.0, 42.0, 6.0, length),
            rect(21.0, 42.0 + length - level, 6.0, level),
        )
    } else {
        let label_width = if video { 126.0 } else { 44.0 };
        let length = long - 52.0 - label_width;
        (
            rect(long - 4.0 - label_width, 0.0, label_width, SHORT),
            rect(6.0, 0.0, 36.0, SHORT),
            rect(46.0, 21.0, length, 6.0),
            rect(46.0, 21.0, length * filled, 6.0),
        )
    };
    canvas.fill(track, 3.0 * scale, TRACK);
    if filled > 0.0 {
        canvas.fill(fill, 3.0 * scale, FOREGROUND);
    }
    let glyph = match source {
        Source::Volume if value == 0 => "\u{E74F}",
        Source::Volume => "\u{E767}",
        Source::Laptop | Source::External => "\u{E706}",
        Source::Video | Source::NoTrack => "\u{E768}",
    };
    let style = |font, size: f32| Style {
        font,
        size: size * scale,
        align: Align::Center,
        wrap: false,
    };
    // An hour or more in digits is wider than a percentage.
    let size = if video && vertical { 11.0 } else { 13.0 };
    canvas.text(&label, style(w!("Segoe UI"), size), number, FOREGROUND);
    let icons = style(w!("Segoe MDL2 Assets"), 18.0);
    canvas.text(glyph, icons, icon, FOREGROUND);
    canvas
}

/// Words need the width, so this lies flat on every edge.
fn draw_no_track(forward: bool, scale: f32) -> Canvas {
    let (text, glyph) = if forward {
        ("No next track", "\u{E893}")
    } else {
        ("No previous track", "\u{E892}")
    };
    let rect = |x: f32, w: f32| Rect {
        x: x * scale,
        y: 0.0,
        w: w * scale,
        h: SHORT * scale,
    };
    let style = |font, size: f32| Style {
        font,
        size: size * scale,
        align: Align::Center,
        wrap: false,
    };
    let size = |length: f32| (length * scale).round() as i32;
    let mut canvas = Canvas::new(size(LONG_MESSAGE), size(SHORT));
    canvas.fill(rect(0.0, LONG_MESSAGE), 12.0 * scale, BACKGROUND);
    let icons = style(w!("Segoe MDL2 Assets"), 18.0);
    canvas.text(glyph, icons, rect(6.0, 36.0), FOREGROUND);
    let words = style(w!("Segoe UI"), 13.0);
    canvas.text(text, words, rect(42.0, LONG_MESSAGE - 50.0), FOREGROUND);
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_survive_the_trip_through_a_message() {
        assert_eq!(unpack(pack(3845, 9000)), (3845, 9000));
        assert_eq!(clock(3845), "1:04:05");
        assert_eq!(clock(245), "4:05");
    }

    /// Starts a track slide while the volume is still on screen.
    #[test]
    #[ignore = "shows the bar for a moment"]
    fn a_track_slide_hides_the_bar_before_it() {
        let bar = Bar::spawn();
        let window = HWND(bar.window as _);
        let visible = || {
            thread::sleep(std::time::Duration::from_millis(100));
            unsafe { IsWindowVisible(window) }.as_bool()
        };
        bar.begin(Edge::Left, Some(Source::Volume));
        bar.level(Source::Volume, 0.64);
        bar.end();
        assert!(visible());
        bar.begin(Edge::Bottom, Some(Source::NoTrack));
        assert!(!visible());
        bar.no_track(true);
        assert!(visible());
        bar.end();
        thread::sleep(std::time::Duration::from_millis(u64::from(LINGER_MS)));
        assert!(!visible());
    }

    /// Writes pictures of the bar to `target/preview` for a person to look at.
    #[test]
    #[ignore = "writes files"]
    fn preview() {
        std::fs::create_dir_all("target/preview").unwrap();
        let mut pictures = vec![
            ("no-next", draw_no_track(true, 1.0)),
            ("no-previous", draw_no_track(false, 2.0)),
        ];
        for (name, edge, source, value, scale) in [
            ("left", Edge::Left, Source::Volume, 64, 1.0),
            ("mute", Edge::Left, Source::Volume, 0, 1.5),
            ("right", Edge::Right, Source::Laptop, 100, 1.5),
            ("bottom", Edge::Bottom, Source::Volume, 30, 2.0),
            ("top", Edge::Top, Source::Volume, 30, 1.5),
            ("video", Edge::Bottom, Source::Video, pack(720, 2506), 2.0),
            (
                "long",
                Edge::Bottom,
                Source::Video,
                pack(36_905, 40_000),
                1.0,
            ),
            ("side", Edge::Left, Source::Video, pack(4205, 9000), 1.5),
        ] {
            pictures.push((name, draw(edge, source, value, scale)));
        }
        for (name, canvas) in pictures {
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
