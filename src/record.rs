//! Records what the touchpad reports and which mouse events Windows makes from it.
//!
//! Run `touchpad record [file] [step]`. A step name records only that step. A window that covers the screen says what to do,
//! so test clicks cannot reach other programs. `tools/read_recording.py` sums up
//! the file. Keys are recorded as times only, never which key.
//!
//! Each line starts with its kind. `at` is microseconds since the start, and
//! `made` is when Windows made the event, in milliseconds since it started.
//!
//! ```text
//! pad    index width_mm height_mm format-in-hex
//! step   at name
//! touch  at made pad scan-time pressed id,x,y,finger ...
//! raw    report-in-hex
//! mouse  at made event x y flags extra blocked
//! click  at button            A click that reached the window
//! key    at
//! ```

use std::cell::RefCell;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::HRAWINPUT;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

use crate::canvas::{Align, Canvas, Rect, Style};
use crate::touchpad::{self, Input, Touchpad};

pub const ARGUMENT: &str = "record";

/// How close to an edge a finger lands for its clicks to be blocked.
const STRIP_MM: f64 = 8.0;
/// A click this long after the last touch did not come from it.
const CLICK_AFTER: Duration = Duration::from_millis(1000);
/// Touches do not count right after a step begins.
const PAUSE: Duration = Duration::from_millis(1500);
/// Drawing waits this long after a touch, so it cannot delay a click.
const QUIET: Duration = Duration::from_millis(250);
const TIMER: usize = 1;
const TIMER_MS: u32 = 50;

#[derive(Clone, Copy)]
enum Goal {
    Touches(u32),
    /// Counts from the first touch or key.
    Seconds(u64),
}
use Goal::{Seconds, Touches};

/// Part of the pad, as shares of its width and height.
type Area = (f32, f32, f32, f32);

const ALL: Area = (0.0, 0.0, 1.0, 1.0);
const LEFT: Area = (0.0, 0.2, 0.07, 0.6);
const RIGHT: Area = (0.93, 0.2, 0.07, 0.6);
const TOP: Area = (0.2, 0.0, 0.6, 0.11);
const BOTTOM: Area = (0.2, 0.89, 0.6, 0.11);
const TOP_LEFT: Area = (0.0, 0.0, 0.07, 0.11);
const TOP_RIGHT: Area = (0.93, 0.0, 0.07, 0.11);
const BOTTOM_LEFT: Area = (0.0, 0.89, 0.07, 0.11);
const BOTTOM_RIGHT: Area = (0.93, 0.89, 0.07, 0.11);
const MIDDLE: Area = (0.3, 0.3, 0.4, 0.4);

struct Step {
    name: &'static str,
    text: &'static str,
    goal: Goal,
    area: Area,
    /// Whether clicks from touches near an edge are kept from the window.
    block: bool,
}

const fn step(name: &'static str, text: &'static str, goal: Goal, area: Area) -> Step {
    Step {
        name,
        text,
        goal,
        area,
        block: false,
    }
}

const fn blocked(name: &'static str, text: &'static str, goal: Goal, area: Area) -> Step {
    Step {
        block: true,
        ..step(name, text, goal, area)
    }
}

const STEPS: [Step; 24] = [
    step("ready", "Tap the middle once to begin", Touches(1), MIDDLE),
    step("tap-middle", "Tap the middle", Touches(10), MIDDLE),
    step("tap-left", "Tap the left edge", Touches(10), LEFT),
    step("tap-right", "Tap the right edge", Touches(10), RIGHT),
    step("tap-top", "Tap the top edge", Touches(10), TOP),
    step("tap-bottom", "Tap the bottom edge", Touches(10), BOTTOM),
    step(
        "tap-top-left",
        "Tap the top left corner",
        Touches(10),
        TOP_LEFT,
    ),
    step(
        "tap-top-right",
        "Tap the top right corner",
        Touches(10),
        TOP_RIGHT,
    ),
    step(
        "tap-bottom-left",
        "Tap the bottom left corner",
        Touches(10),
        BOTTOM_LEFT,
    ),
    step(
        "tap-bottom-right",
        "Tap the bottom right corner",
        Touches(10),
        BOTTOM_RIGHT,
    ),
    step(
        "double-left",
        "Double-tap the left edge, 6 times",
        Touches(12),
        LEFT,
    ),
    step(
        "double-top-right",
        "Double-tap the top right corner, 6 times",
        Touches(12),
        TOP_RIGHT,
    ),
    step(
        "press-middle",
        "Press the pad down until it clicks, in the middle",
        Touches(5),
        MIDDLE,
    ),
    step(
        "press-bottom-right",
        "Press the pad down until it clicks, in the bottom right corner",
        Touches(5),
        BOTTOM_RIGHT,
    ),
    step(
        "swipe-top",
        "Swipe down from above the top edge",
        Touches(10),
        TOP,
    ),
    step(
        "swipe-sides",
        "Swipe in from the left and right edges",
        Touches(10),
        ALL,
    ),
    step(
        "pointer",
        "Move the pointer around and tap as you normally do",
        Seconds(30),
        ALL,
    ),
    step(
        "scroll",
        "Scroll and zoom with two fingers",
        Seconds(15),
        ALL,
    ),
    step(
        "palm",
        "Rest your palms on the pad, lift them, and repeat",
        Seconds(20),
        ALL,
    ),
    step(
        "typing",
        "Type anything, with your hands where they normally rest",
        Seconds(40),
        ALL,
    ),
    blocked(
        "block-edges",
        "Tap all four edges, a few times each",
        Touches(20),
        ALL,
    ),
    blocked(
        "block-corners",
        "Tap all four corners, a few times each",
        Touches(20),
        ALL,
    ),
    blocked(
        "block-double",
        "Double-tap the left edge, 6 times",
        Touches(12),
        LEFT,
    ),
    blocked(
        "block-middle",
        "Tap the middle. These taps still click",
        Touches(5),
        MIDDLE,
    ),
];

/// The file, apart from the rest of the state, so the mouse hook can always write.
struct Log {
    start: Instant,
    file: BufWriter<File>,
}

/// The last finger that landed.
#[derive(Clone, Copy)]
struct Landing {
    at_edge: bool,
    pressed: bool,
    last_seen: Instant,
}

struct State {
    pads: Vec<Touchpad>,
    size: (f64, f64),
    path: PathBuf,
    step: usize,
    is_only_step: bool,
    step_began: Instant,
    /// When a timed step got its first touch or key.
    clock: Option<Instant>,
    shown_seconds: u64,
    touches: u32,
    is_touched: bool,
    last_touch: Instant,
    needs_drawing: bool,
}

thread_local! {
    static LOG: RefCell<Option<Log>> = const { RefCell::new(None) };
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static LANDING: RefCell<Option<Landing>> = const { RefCell::new(None) };
    static BLOCKING: RefCell<Blocking> = const { RefCell::new(Blocking { on: false, up: 0 }) };
}

struct Blocking {
    on: bool,
    /// The button release that belongs to a blocked press.
    up: u32,
}

fn with_state<T>(run: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

/// Writes a line that starts with its kind and the time.
fn log(kind: &str, rest: &str) {
    LOG.with_borrow_mut(|log| {
        if let Some(log) = log {
            let at = log.start.elapsed().as_micros();
            // A full disk also fails the flush at the end of the step.
            let _ = writeln!(log.file, "{kind} {at} {rest}");
        }
    });
}

fn log_plain(line: &str) {
    LOG.with_borrow_mut(|log| {
        if let Some(log) = log {
            let _ = writeln!(log.file, "{line}");
        }
    });
}

fn flush() -> std::io::Result<()> {
    LOG.with_borrow_mut(|log| log.as_mut().map_or(Ok(()), |log| log.file.flush()))
}

pub fn run(path: Option<String>, only: Option<String>) -> Result<()> {
    let first = match &only {
        Some(name) => STEPS
            .iter()
            .position(|step| step.name == name)
            .ok_or_else(|| std::io::Error::other(format!("there is no step called {name}")))?,
        None => 0,
    };
    let path = std::path::absolute(path.unwrap_or_else(|| "recording.txt".into()))?;
    let pads = touchpad::connected();
    let Some(pad) = pads.first() else {
        return Err(std::io::Error::other("this laptop has no Precision Touchpad").into());
    };
    let size = (pad.width(), pad.height());
    // An earlier recording is never replaced.
    let file = File::create_new(&path)?;
    LOG.set(Some(Log {
        start: Instant::now(),
        file: BufWriter::new(file),
    }));
    for (index, pad) in pads.iter().enumerate() {
        log_pad(index, pad);
    }
    let now = Instant::now();
    STATE.set(Some(State {
        pads,
        size,
        path,
        step: first,
        is_only_step: only.is_some(),
        step_began: now,
        clock: None,
        shown_seconds: 0,
        touches: 0,
        is_touched: false,
        last_touch: now,
        needs_drawing: true,
    }));
    log("step", STEPS[first].name);
    BLOCKING.with_borrow_mut(|b| b.on |= STEPS[first].block);

    let window = create_window()?;
    touchpad::register(window)?;
    let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), None, 0) }?;
    unsafe { SetTimer(Some(window), TIMER, TIMER_MS, None) };
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if message.message == WM_INPUT {
            on_touch(HRAWINPUT(message.lParam.0 as _), message.time);
        }
        unsafe { DispatchMessageW(&message) };
    }
    unsafe { UnhookWindowsHookEx(hook) }?;
    flush()?;
    if let Some(path) = with_state(|s| s.path.display().to_string()) {
        println!("Recording: {path}");
    }
    Ok(())
}

fn log_pad(index: usize, pad: &Touchpad) {
    let format: Vec<u8> = pad.format().iter().flat_map(|v| v.to_le_bytes()).collect();
    let (w, h) = (pad.width(), pad.height());
    log_plain(&format!("pad {index} {w:.2} {h:.2} {}", hex(&format)));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn create_window() -> Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        lpszClassName: w!("TouchpadRecorder"),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }?,
        ..Default::default()
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(monitor, &mut info).ok()?;
        let area = info.rcMonitor;
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_APPWINDOW,
            class.lpszClassName,
            w!("touchpad recorder"),
            WS_POPUP,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            None,
            None,
            None,
            None,
        )?;
        with_state(|s| s.draw(window)).unwrap_or(Ok(()))?;
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(window);
        center_cursor(window);
        Ok(window)
    }
}

fn center_cursor(window: HWND) {
    let mut place = Default::default();
    unsafe {
        if GetWindowRect(window, &mut place).is_ok() {
            let _ = SetCursorPos(
                (place.left + place.right) / 2,
                (place.top + place.bottom) / 2,
            );
        }
    }
}

fn on_touch(handle: HRAWINPUT, made: u32) {
    let Some(mut input) = Input::read(handle) else {
        return;
    };
    let device = input.device;
    let Some(Some(index)) = with_state(|s| s.pad_index(device)) else {
        return;
    };
    for report in input.reports() {
        let Some((touches, pressed, scan, size)) = with_state(|s| {
            let pad = &s.pads[index];
            let size = (pad.width(), pad.height());
            let scan = pad.scan_time(report).unwrap_or(0);
            (pad.touches(report), pad.is_pressed(report), scan, size)
        }) else {
            return;
        };
        let mut line = format!("{made} {index} {scan} {}", u8::from(pressed));
        for (c, finger) in &touches {
            let _ = write!(
                line,
                " {},{:.2},{:.2},{}",
                c.id,
                c.x,
                c.y,
                u8::from(*finger)
            );
        }
        log("touch", &line);
        log_plain(&format!("raw {}", hex(report)));

        let now = Instant::now();
        LANDING.with_borrow_mut(|landing| {
            let was_touched = with_state(|s| s.is_touched) == Some(true);
            if let ([(c, _)], false) = (touches.as_slice(), was_touched) {
                *landing = Some(Landing {
                    at_edge: c.x.min(size.0 - c.x).min(c.y).min(size.1 - c.y) <= STRIP_MM,
                    pressed,
                    last_seen: now,
                });
            } else if let Some(landing) = landing {
                landing.pressed |= pressed;
                landing.at_edge &= touches.len() < 2;
                landing.last_seen = now;
            }
        });
        with_state(|s| s.count_touch(!touches.is_empty(), now));
    }
}

/// Records every mouse event and blocks the clicks that a step wants blocked.
unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let next = || unsafe { CallNextHookEx(None, code, wparam, lparam) };
    if code != HC_ACTION as i32 {
        return next();
    }
    let event = unsafe { *(lparam.0 as *const MSLLHOOKSTRUCT) };
    let kind = wparam.0 as u32;
    let from_edge = LANDING.with_borrow(|landing| {
        landing.is_some_and(|l| l.at_edge && !l.pressed && l.last_seen.elapsed() < CLICK_AFTER)
    });
    let block = BLOCKING.with_borrow_mut(|blocking| match kind {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN if blocking.on && from_edge => {
            blocking.up = if kind == WM_LBUTTONDOWN {
                WM_LBUTTONUP
            } else {
                WM_RBUTTONUP
            };
            true
        }
        _ if kind == blocking.up => {
            blocking.up = 0;
            true
        }
        _ => false,
    });
    let name = match kind {
        WM_MOUSEMOVE => "move",
        WM_LBUTTONDOWN => "left-down",
        WM_LBUTTONUP => "left-up",
        WM_RBUTTONDOWN => "right-down",
        WM_RBUTTONUP => "right-up",
        WM_MOUSEWHEEL => "wheel",
        WM_MOUSEHWHEEL => "wheel-sideways",
        _ => "other",
    };
    log(
        "mouse",
        &format!(
            "{} {name} {} {} {} {:x} {}",
            event.time,
            event.pt.x,
            event.pt.y,
            event.flags,
            event.dwExtraInfo,
            u8::from(block)
        ),
    );
    if block { LRESULT(1) } else { next() }
}

extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_LBUTTONDOWN => log("click", "left"),
        WM_RBUTTONDOWN => log("click", "right"),
        WM_KEYDOWN => {
            let key = wparam.0 as u16;
            if key == VK_ESCAPE.0 {
                let _ = unsafe { DestroyWindow(window) };
                return LRESULT(0);
            }
            log("key", "");
            let is_done = with_state(|s| s.on_key(key == VK_RETURN.0));
            if is_done == Some(true) {
                let _ = unsafe { DestroyWindow(window) };
            }
        }
        WM_TIMER => {
            if with_state(State::advance) == Some(true) {
                center_cursor(window);
                if let Err(e) = flush() {
                    eprintln!("The recording could not be saved: {e}");
                }
            }
            if let Some(Err(e)) = with_state(|s| s.draw_if_quiet(window)) {
                eprintln!("The recorder could not be drawn: {e}");
            }
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

impl State {
    fn current(&self) -> Option<&'static Step> {
        STEPS.get(self.step)
    }

    /// Opens a touchpad that reconnected, for example after sleep.
    fn pad_index(&mut self, device: windows::Win32::Foundation::HANDLE) -> Option<usize> {
        if let Some(index) = self.pads.iter().position(|p| p.device == device) {
            return Some(index);
        }
        let pad = Touchpad::open(device)?;
        log_pad(self.pads.len(), &pad);
        self.pads.push(pad);
        Some(self.pads.len() - 1)
    }

    fn is_paused(&self) -> bool {
        self.step_began.elapsed() < PAUSE
    }

    /// Counts a touch when its last finger lifts.
    fn count_touch(&mut self, is_touched: bool, now: Instant) {
        if self.is_touched && !is_touched && !self.is_paused() {
            self.touches += 1;
            self.needs_drawing = true;
        }
        if is_touched && !self.is_paused() {
            self.clock.get_or_insert(now);
        }
        self.is_touched = is_touched;
        self.last_touch = now;
    }

    /// Returns whether Enter was pressed after the last step.
    fn on_key(&mut self, enter: bool) -> bool {
        let Some(step) = self.current() else {
            return enter;
        };
        if matches!(step.goal, Seconds(_)) && !self.is_paused() {
            self.clock.get_or_insert_with(Instant::now);
        } else if enter {
            self.begin_next();
        }
        false
    }

    fn is_step_done(&self) -> bool {
        match self.current().map(|step| step.goal) {
            // The click from the last tap still belongs to this step.
            Some(Touches(count)) => {
                self.touches >= count && !self.is_touched && self.last_touch.elapsed() > CLICK_AFTER
            }
            Some(Seconds(seconds)) => {
                self.clock.is_some_and(|c| c.elapsed().as_secs() >= seconds) && !self.is_touched
            }
            None => false,
        }
    }

    /// Goes to the next step when this one is done.
    fn advance(&mut self) -> bool {
        let done = self.is_step_done();
        if done {
            self.begin_next();
        }
        let seconds = self.clock.map_or(0, |c| c.elapsed().as_secs());
        if self.shown_seconds != seconds {
            self.shown_seconds = seconds;
            self.needs_drawing = true;
        }
        done
    }

    fn begin_next(&mut self) {
        self.step = if self.is_only_step {
            STEPS.len()
        } else {
            self.step + 1
        };
        self.step_began = Instant::now();
        self.clock = None;
        self.touches = 0;
        self.needs_drawing = true;
        BLOCKING.with_borrow_mut(|b| b.on = self.current().is_some_and(|s| s.block));
        log("step", self.current().map_or("done", |s| s.name));
    }

    fn draw_if_quiet(&mut self, window: HWND) -> Result<()> {
        if !self.needs_drawing || self.is_touched || self.last_touch.elapsed() < QUIET {
            return Ok(());
        }
        self.draw(window)
    }

    fn draw(&mut self, window: HWND) -> Result<()> {
        self.needs_drawing = false;
        let mut place = Default::default();
        unsafe { GetWindowRect(window, &mut place)? };
        let size = (place.right - place.left, place.bottom - place.top);
        let scale = unsafe { GetDpiForWindow(window) } as f32 / 96.0;
        self.picture(size, scale).show_on(window, None)
    }

    fn picture(&self, (width, height): (i32, i32), scale: f32) -> Canvas {
        let mut canvas = Canvas::new(width, height);
        let (w, h) = (width as f32, height as f32);
        let full = Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        };
        canvas.fill(full, 0.0, 0xFF_18_18_18);
        let mut line = |text: &str, middle: f32, size: f32, color| {
            let style = Style {
                font: w!("Segoe UI"),
                size: size * scale,
                align: Align::Center,
                wrap: false,
            };
            let rect = Rect {
                y: middle * h - size * scale,
                h: 2.0 * size * scale,
                ..full
            };
            canvas.text(text, style, rect, color);
        };
        let Some(step) = self.current() else {
            line("Done. Thank you.", 0.4, 34.0, 0xFF_FF_FF_FF);
            let saved = format!("The recording is in {}", self.path.display());
            line(&saved, 0.5, 18.0, 0xFF_B0_B0_B0);
            line("Press Enter to close", 0.58, 18.0, 0xFF_B0_B0_B0);
            return canvas;
        };
        let progress = match step.goal {
            Touches(goal) => format!("{} of {goal}", self.touches.min(goal)),
            Seconds(goal) => {
                let used = self.clock.map_or(0, |c| c.elapsed().as_secs());
                format!("{} seconds left", goal.saturating_sub(used))
            }
        };
        let hint = match step.goal {
            Touches(_) => "One about every second. Enter skips this step and Esc stops.",
            Seconds(_) => "The time starts when you do. Esc stops.",
        };
        let number = format!("Step {} of {}", self.step + 1, STEPS.len());
        line(&number, 0.1, 18.0, 0xFF_B0_B0_B0);
        line(step.text, 0.18, 34.0, 0xFF_FF_FF_FF);
        line(&progress, 0.27, 26.0, 0xFF_6C_CB_5F);
        line(hint, 0.92, 18.0, 0xFF_B0_B0_B0);

        let pad_h = h * 0.5;
        let pad_w = pad_h * (self.size.0 / self.size.1) as f32;
        let (left, top) = ((w - pad_w) / 2.0, h * 0.35);
        let place = |(x, y, w, h): Area| Rect {
            x: left + x * pad_w,
            y: top + y * pad_h,
            w: w * pad_w,
            h: h * pad_h,
        };
        canvas.fill(place(ALL), 14.0 * scale, 0xFF_2C_2C_2C);
        canvas.fill(place(step.area), 6.0 * scale, 0x90_6C_CB_5F);
        canvas.outline(place(ALL), 14.0 * scale, 2.0 * scale, 0xFF_60_60_60);
        canvas
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput,
    };

    use super::*;

    /// Records two clicks. The first seems to come from a tap on an edge. Run it
    /// with `cargo test record -- --ignored`.
    #[test]
    #[ignore = "covers the screen and sends real input"]
    fn a_blocked_click_never_reaches_the_window() {
        let path = std::env::temp_dir().join(format!("recording-{}.txt", std::process::id()));
        BLOCKING.with_borrow_mut(|b| b.on = true);
        LANDING.set(Some(Landing {
            at_edge: true,
            pressed: false,
            last_seen: Instant::now() + Duration::from_millis(500),
        }));
        let sender = thread::spawn(|| {
            thread::sleep(Duration::from_millis(1000));
            click();
            thread::sleep(Duration::from_millis(1000));
            click();
            thread::sleep(Duration::from_millis(300));
            press_escape();
        });
        run(Some(path.display().to_string()), None).unwrap();
        sender.join().unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let blocked: Vec<_> = text
            .lines()
            .filter(|l| l.starts_with("mouse") && !l.contains(" move "))
            .map(|l| {
                let parts: Vec<_> = l.split(' ').collect();
                (parts[3], *parts.last().unwrap())
            })
            .collect();
        assert_eq!(
            blocked,
            [
                ("left-down", "1"),
                ("left-up", "1"),
                ("left-down", "0"),
                ("left-up", "0")
            ]
        );
        assert_eq!(text.lines().filter(|l| l.starts_with("click")).count(), 1);
        assert!(text.starts_with("pad 0 "), "{text}");
    }

    /// Writes pictures of the window to `target/preview` for a person to look at.
    #[test]
    #[ignore = "writes files"]
    fn preview() {
        std::fs::create_dir_all("target/preview").unwrap();
        let now = Instant::now();
        let mut state = State {
            pads: Vec::new(),
            size: (117.0, 72.0),
            path: "C:\\Users\\name\\recording.txt".into(),
            step: 0,
            is_only_step: false,
            step_began: now,
            clock: None,
            shown_seconds: 0,
            touches: 3,
            is_touched: false,
            last_touch: now,
            needs_drawing: true,
        };
        for step in [2, 13, 19, STEPS.len()] {
            state.step = step;
            let canvas = state.picture((1280, 800), 1.0);
            let bytes: Vec<u8> = canvas
                .pixels()
                .iter()
                .flat_map(|p| p.to_le_bytes())
                .collect();
            let name = format!("target/preview/record-{step}-1280x800.bgra");
            std::fs::write(name, bytes).unwrap();
        }
    }

    fn click() {
        for flags in [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP] {
            send(INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            });
        }
    }

    fn press_escape() {
        send(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_ESCAPE,
                    ..Default::default()
                },
            },
        });
        send(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_ESCAPE,
                    dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }

    fn send(input: INPUT) {
        assert_eq!(unsafe { SendInput(&[input], size_of::<INPUT>() as i32) }, 1);
    }
}
