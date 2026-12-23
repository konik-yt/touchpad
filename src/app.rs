//! Receives touch input and runs the action for each edge.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_NOT_SUPPORTED, HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::HRAWINPUT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetMessageW, HWND_MESSAGE, KillTimer, MSG, PostMessageW,
    SetTimer, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_INPUT, WM_TIMER,
};
use windows::core::{Error, Result, w};

use crate::actions::Actions;
use crate::config::{Action, Config, ConfigFile, EdgeSettings};
use crate::cursor::Freeze;
use crate::foreground;
use crate::gesture::{Edge, Event, Recognizer, Strips};
use crate::startup;
use crate::touchpad::{self, Input, Touchpad};
use crate::tray::{Request, Tray};

/// The cursor unfreezes if no touch report arrives for this long.
const SILENCE: Duration = Duration::from_millis(500);
/// Sent by the tray when the user chooses Quit.
const WM_QUIT_APP: u32 = WM_APP;
/// Sent by the tray when the settings window saved a change.
const WM_RELOAD: u32 = WM_APP + 1;
const WATCHDOG: usize = 1;
const WATCHDOG_MS: u32 = 100;

struct Pad {
    touchpad: Touchpad,
    recognizer: Recognizer,
}

impl Pad {
    fn new(touchpad: Touchpad, strips: Strips) -> Self {
        let recognizer = Recognizer::new(touchpad.width(), touchpad.height(), strips);
        Self {
            touchpad,
            recognizer,
        }
    }

    fn edge_length(&self, edge: Edge) -> f64 {
        if edge.is_level() {
            self.touchpad.width()
        } else {
            self.touchpad.height()
        }
    }
}

struct App {
    window: HWND,
    pads: Vec<Pad>,
    config: Config,
    /// The settings for the touch in progress, which depend on the program in front.
    here: Config,
    /// Product names of the programs that were in front.
    products: Products,
    file: Option<ConfigFile>,
    actions: Actions,
    tray: Tray,
    /// Whether the touch in progress began in a program where gestures are off.
    disabled_here: bool,
    freeze: Option<Freeze>,
    last_report: Instant,
    slowest_update: Duration,
}

pub fn run() -> Result<()> {
    let config = Config::default();
    let pads: Vec<_> = touchpad::connected()
        .into_iter()
        .map(|touchpad| Pad::new(touchpad, strips(&config)))
        .collect();
    if pads.is_empty() {
        return Err(Error::new(
            ERROR_NOT_SUPPORTED.to_hresult(),
            "This laptop has no Precision Touchpad, so edge gestures cannot work.",
        ));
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

    let file = ConfigFile::open();
    let address = window.0 as isize;
    let tray = Tray::spawn(move |request| {
        let window = HWND(address as _);
        let message = match request {
            Request::Quit => WM_QUIT_APP,
            Request::ReloadSettings => WM_RELOAD,
        };
        let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
    });
    if let Err(e) = &file {
        tray.notify(&format!("The settings file could not be opened: {e}"));
    }

    let mut app = App {
        window,
        pads,
        here: config.clone(),
        config,
        products: Products::new(),
        file: file.ok(),
        actions: Actions::new(),
        tray,
        disabled_here: false,
        freeze: None,
        last_report: Instant::now(),
        slowest_update: Duration::ZERO,
    };
    if let Some(file) = &app.file {
        println!("Settings: {}", file.path().display());
    }
    app.reload_settings();
    println!(
        "Slide one finger along the left, right, top or bottom edge. Quit from the tray icon."
    );

    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        match message.message {
            WM_INPUT => app.on_input(HRAWINPUT(message.lParam.0 as _)),
            WM_TIMER if message.wParam.0 == WATCHDOG => app.on_watchdog(),
            WM_RELOAD => app.reload_settings(),
            WM_QUIT_APP => break,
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
            let Some(touches) = self.pads[index].touchpad.read(report) else {
                continue;
            };
            let contacts = touches.fingers;
            if !contacts.is_empty() && self.pads[index].recognizer.is_idle() {
                self.on_touch(index);
            }
            let blocked = self.disabled_here || self.tray.is_paused() || button_held();
            let recognizer = &mut self.pads[index].recognizer;
            if let Some(event) = recognizer.update(&contacts, blocked) {
                self.on_event(event, index, received);
            }
        }
        self.slowest_update = self.slowest_update.max(received.elapsed());
    }

    /// Runs once when a finger first lands. The program in front decides the
    /// settings until the finger lifts.
    fn on_touch(&mut self, pad: usize) {
        self.reload_settings();
        let (app, here) = settings_in_front(&self.config, &mut self.products);
        self.disabled_here = app.is_some_and(|i| !self.config.apps[i].gestures);
        self.pads[pad].recognizer.set_strips(strips(&here));
        self.here = here;
    }

    /// Reads the settings file if it changed. Wrong settings are reported and
    /// the previous ones stay in use. A touch in progress keeps the settings it
    /// began with, and the next one takes the new ones.
    fn reload_settings(&mut self) {
        match self.file.as_mut().and_then(ConfigFile::read_if_changed) {
            Some(Ok(config)) => {
                self.config = config;
                self.update_startup();
                println!("Settings loaded.");
            }
            Some(Err(e)) => self
                .tray
                .notify(&format!("The settings file has a mistake. {e}")),
            None => {}
        }
    }

    fn update_startup(&self) {
        // A build made while developing must not register itself.
        if cfg!(debug_assertions) {
            return;
        }
        if let Err(e) = startup::set(self.config.start_with_windows) {
            self.tray
                .notify(&format!("Starting with Windows could not be changed: {e}"));
        }
    }

    /// Windows gives a touchpad a new handle when it reconnects, for example
    /// after sleep, so unknown handles are opened here.
    fn pad_index(&mut self, input: &Input) -> Option<usize> {
        let known = self
            .pads
            .iter()
            .position(|p| p.touchpad.device == input.device);
        known.or_else(|| {
            self.pads.push(Pad::new(
                Touchpad::open(input.device)?,
                strips(&self.config),
            ));
            Some(self.pads.len() - 1)
        })
    }

    fn on_event(&mut self, event: Event, pad: usize, received: Instant) {
        match event {
            Event::Started(edge) => {
                self.hold_cursor();
                unsafe { SetTimer(Some(self.window), WATCHDOG, WATCHDOG_MS, None) };
                let length = self.pads[pad].edge_length(edge);
                self.actions.begin(edge, length, &self.here);
            }
            Event::Moved(mm) => {
                self.hold_cursor();
                self.actions.add(mm, received);
            }
            Event::Ended => {
                self.freeze = None;
                self.actions.end();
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

/// Product names by path, so each program file is read once while the app runs.
pub type Products = HashMap<PathBuf, Option<String>>;

/// The settings that apply in the program in front, and its entry in
/// `apps`. Nothing is looked up if there are no programs.
pub fn settings_in_front(config: &Config, products: &mut Products) -> (Option<usize>, Config) {
    let program = (!config.apps.is_empty())
        .then(foreground::program)
        .flatten();
    let found = program.and_then(|program| {
        config.find_app(&program.name(), || {
            let read = || program.product();
            products
                .entry(program.path.clone())
                .or_insert_with(read)
                .clone()
        })
    });
    (found, config.for_app(found))
}

fn strips(config: &Config) -> Strips {
    let width = |edge: &EdgeSettings| (edge.action != Action::Off).then_some(edge.width_mm);
    Strips {
        left: width(&config.left),
        right: width(&config.right),
        bottom: width(&config.bottom),
        top: width(&config.top),
    }
}

fn button_held() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .iter()
        .any(|key| unsafe { GetAsyncKeyState(key.0.into()) } < 0)
}
