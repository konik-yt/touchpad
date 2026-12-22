//! Receives touch input and runs the action for each edge.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::HRAWINPUT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetMessageW, HWND_MESSAGE, KillTimer, MSG, SetTimer,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT, WM_TIMER,
};
use windows::core::{Result, w};

use crate::brightness::Brightness;
use crate::cursor::Freeze;
use crate::gesture::{Edge, Event, Recognizer, Strips};
use crate::keys::Seek;
use crate::level::Slider;
use crate::touchpad::{self, Input, Touchpad};
use crate::volume::Volume;

/// The part of the pad's height that covers 0 to 100%. A finger cannot use the
/// full height, because it has to start and stop on the pad.
const FULL_SLIDE: f64 = 0.85;
/// The cursor unfreezes if no touch report arrives for this long.
const SILENCE: Duration = Duration::from_millis(500);
const WATCHDOG: usize = 1;
const WATCHDOG_MS: u32 = 100;

struct Pad {
    touchpad: Touchpad,
    recognizer: Recognizer,
}

impl Pad {
    fn new(touchpad: Touchpad) -> Self {
        let recognizer = Recognizer::new(
            touchpad.width(),
            touchpad.height(),
            Strips {
                left: Some(8.0),
                right: Some(8.0),
                bottom: Some(8.0),
            },
        );
        Self {
            touchpad,
            recognizer,
        }
    }
}

struct App {
    window: HWND,
    pads: Vec<Pad>,
    volume: Slider,
    brightness: Slider,
    seek: Seek,
    freeze: Option<Freeze>,
    last_report: Instant,
    slowest_update: Duration,
}

pub fn run() -> Result<()> {
    let pads: Vec<_> = touchpad::connected().into_iter().map(Pad::new).collect();
    if pads.is_empty() {
        eprintln!("This laptop has no Precision Touchpad, so edge gestures cannot work.");
        return Ok(());
    }
    for Pad { touchpad, .. } in &pads {
        println!(
            "Found a {:.0} by {:.0} mm touchpad.",
            touchpad.width(),
            touchpad.height()
        );
    }

    // A window that is never shown. Raw Input needs one to send reports to.
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            None,
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?
    };
    touchpad::register(window)?;

    let mut app = App {
        window,
        pads,
        volume: Slider::spawn("volume", Volume::open),
        brightness: Slider::spawn("brightness", Brightness::open),
        seek: Seek::default(),
        freeze: None,
        last_report: Instant::now(),
        slowest_update: Duration::ZERO,
    };
    println!("Slide one finger along the left, right or bottom edge. Press Ctrl+C to quit.");

    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        match message.message {
            WM_INPUT => app.on_input(HRAWINPUT(message.lParam.0 as _)),
            WM_TIMER if message.wParam.0 == WATCHDOG => app.on_watchdog(),
            _ => {}
        }
        unsafe { DispatchMessageW(&message) };
    }
    Ok(())
}

impl App {
    fn on_input(&mut self, handle: HRAWINPUT) {
        let received = Instant::now();
        let Some(mut input) = Input::read(handle) else {
            return;
        };
        let Some(index) = self.pad_index(&input) else {
            return;
        };
        self.last_report = received;
        for report in input.reports() {
            let pad = &mut self.pads[index];
            let Some(contacts) = pad.touchpad.read(report) else {
                continue;
            };
            if let Some(event) = pad.recognizer.update(&contacts, button_held()) {
                self.on_event(event, index, received);
            }
        }
        self.slowest_update = self.slowest_update.max(received.elapsed());
    }

    /// Windows gives a touchpad a new handle when it reconnects, for example
    /// after sleep, so unknown handles are opened here.
    fn pad_index(&mut self, input: &Input) -> Option<usize> {
        let known = self
            .pads
            .iter()
            .position(|p| p.touchpad.device == input.device);
        known.or_else(|| {
            self.pads.push(Pad::new(Touchpad::open(input.device)?));
            Some(self.pads.len() - 1)
        })
    }

    fn on_event(&mut self, event: Event, pad: usize, received: Instant) {
        match event {
            Event::Started(edge) => {
                self.hold_cursor();
                unsafe { SetTimer(Some(self.window), WATCHDOG, WATCHDOG_MS, None) };
                match edge {
                    Edge::Left => self.volume.begin(),
                    Edge::Right => self.brightness.begin(),
                    Edge::Bottom => self.seek.begin(),
                }
            }
            Event::Moved(edge, mm) => {
                self.hold_cursor();
                let level = mm / (self.pads[pad].touchpad.height() * FULL_SLIDE);
                match edge {
                    Edge::Left => self.volume.add(level, received),
                    Edge::Right => self.brightness.add(level, received),
                    Edge::Bottom => self.seek.add(mm),
                }
            }
            Event::Ended => {
                self.freeze = None;
                let _ = unsafe { KillTimer(Some(self.window), WATCHDOG) };
                println!(
                    "Slide ended. Slowest touch update so far: {:.2} ms",
                    self.slowest_update.as_secs_f64() * 1000.0
                );
            }
        }
    }

    fn hold_cursor(&mut self) {
        if self.freeze.is_none() {
            self.freeze = Freeze::start()
                .inspect_err(|e| eprintln!("Could not freeze the cursor: {e}"))
                .ok();
        }
    }

    /// Frees the cursor if reports stop. The slide continues if they resume.
    fn on_watchdog(&mut self) {
        if self.freeze.is_some() && self.last_report.elapsed() > SILENCE {
            self.freeze = None;
            println!("No touch reports for {SILENCE:?}, so the cursor is free again.");
        }
    }
}

fn button_held() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .iter()
        .any(|key| unsafe { GetAsyncKeyState(key.0.into()) } < 0)
}
