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
use crate::config::{Action, Config, ConfigFile, EdgeSettings, Gesture};
use crate::cursor::{self, MouseHook};
use crate::foreground;
use crate::gesture::{Edge, Event, Recognizer, Spot, Strips};
use crate::tap::{Single, Taps};
use crate::touchpad::{self, Input, Touches, Touchpad};
use crate::tray::{Request, Tray};
use crate::typing::{self, Sender};
use crate::{splash, startup};

/// The cursor unfreezes, and the click hook goes, if no touch report arrives
/// for this long.
const SILENCE: Duration = Duration::from_millis(500);
/// A slide cancels if no touch report arrives for this long.
const CANCEL_SILENCE: Duration = Duration::from_secs(3);
/// Sent by the tray when the user chooses Quit.
const WM_QUIT_APP: u32 = WM_APP;
/// Sent by the tray when the settings window saved a change.
const WM_RELOAD: u32 = WM_APP + 1;
/// Sent by the tray when an update is in place.
const WM_RESTART: u32 = WM_APP + 2;
const WATCHDOG: usize = 1;
const WATCHDOG_MS: u32 = 100;
/// Takes the click hook away once the taps no longer need it.
const CLICK_WATCH: usize = 2;
const CLICK_WATCH_MS: u32 = 50;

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
    sliding: bool,
    freeze: Option<MouseHook>,
    click_block: Option<MouseHook>,
    last_report: Instant,
    slowest_update: Duration,
}

/// Why the app stopped.
pub enum End {
    Quit,
    /// An update replaced the `.exe`.
    Restart,
}

/// A window that is never shown. Raw Input needs one to send reports to.
pub fn message_window() -> Result<HWND> {
    unsafe {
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
        )
    }
}

/// `splash` plays the start animation and then opens the settings window.
pub fn run(splash: bool) -> Result<End> {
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

    let window = message_window()?;
    touchpad::register(window)?;
    if let Err(e) = typing::register(window) {
        eprintln!("Could not notice typing, so a palm may count as a tap: {e}");
    }

    let file = ConfigFile::open();
    let address = window.0 as isize;
    let tray = Tray::spawn(move |request| {
        let window = HWND(address as _);
        let message = match request {
            Request::Quit => WM_QUIT_APP,
            Request::ReloadSettings => WM_RELOAD,
            Request::Restart => WM_RESTART,
        };
        let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
    });
    if let Err(e) = &file {
        tray.notify(&format!("The settings file could not be opened: {e}"));
    }

    if splash && let Err(e) = splash::start() {
        eprintln!("The start animation did not start: {e}");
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
        sliding: false,
        freeze: None,
        click_block: None,
        last_report: Instant::now(),
        slowest_update: Duration::ZERO,
    };
    if let Some(file) = &app.file {
        println!("Settings: {}", file.path().display());
    }
    app.reload_settings();
    println!(
        "Slide one finger along an edge, or tap an edge or a corner that has an action. \
         Quit from the tray icon."
    );

    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        match message.message {
            WM_INPUT => app.on_input(HRAWINPUT(message.lParam.0 as _)),
            WM_TIMER if message.wParam.0 == WATCHDOG => app.on_watchdog(),
            WM_TIMER if message.wParam.0 == CLICK_WATCH => app.on_click_watch(),
            WM_RELOAD => app.reload_settings(),
            WM_QUIT_APP => break,
            WM_RESTART => return Ok(End::Restart),
            _ => {}
        }
        unsafe { DispatchMessageW(&message) };
    }
    Ok(End::Quit)
}

impl App {
    fn on_input(&mut self, handle: HRAWINPUT) {
        let received = Instant::now();
        match typing::sender(handle) {
            Some(Sender::Device) => {}
            Some(Sender::Keyboard) => {
                cursor::with_taps(|taps| taps.on_key(received));
                return self.finish_singles(Some(received));
            }
            // `Input::read` below would copy the data of a key, so nothing that
            // could be one gets there.
            Some(Sender::Program) | None => return,
        }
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
            let first = !touches.fingers.is_empty() && self.pads[index].recognizer.is_idle();
            if first {
                self.on_touch(index);
            }
            let stopped = self.disabled_here || self.tray.is_paused();
            let held = button_held();
            let recognizer = &mut self.pads[index].recognizer;
            if let Some(event) = recognizer.update(&touches.fingers, stopped || held) {
                self.on_event(event, index, received);
            }
            if first {
                let edges = self.pads[index].recognizer.pending_edges();
                self.actions.prepare(&self.here, edges);
            }
            let tapped = self.tap(index, &touches, stopped, held, received);
            // A waiting tap that this report ended runs before the tap that did.
            self.finish_singles(Some(received));
            if let Some((spot, gesture)) = tapped {
                self.actions.tap(spot, gesture, &self.here);
            }
        }
        self.watch_clicks(received);
        self.slowest_update = self.slowest_update.max(received.elapsed());
    }

    /// Returns the spot of a tap that just ended.
    fn tap(
        &self,
        pad: usize,
        touches: &Touches,
        stopped: bool,
        held: bool,
        received: Instant,
    ) -> Option<(Spot, Gesture)> {
        let touchpad = &self.pads[pad].touchpad;
        let size = (touchpad.width(), touchpad.height());
        let here = &self.here;
        cursor::with_taps(|taps| {
            // A click of the touch before can still hold its button down.
            let blocked = stopped || (held && !taps.may_hold_click(received));
            let action_at = |spot| {
                here.enabled(spot, Gesture::Tap)
                    || (matches!(spot, Spot::Corner(_))
                        && (here.enabled(spot, Gesture::DoubleTap)
                            || here.enabled(spot, Gesture::Hold)))
            };
            taps.update(touches, received, blocked, size, action_at)
                .map(|spot| (spot, taps.gesture))
        })
    }

    /// Installs the click hook while the taps need it, and takes it away after.
    fn watch_clicks(&mut self, now: Instant) {
        let needed = cursor::with_taps(|taps| taps.needs_hook(now));
        if needed && self.click_block.is_none() {
            self.click_block = MouseHook::block_clicks()
                .inspect_err(|e| eprintln!("Could not block the clicks of taps: {e}"))
                .ok();
            if self.click_block.is_some() {
                unsafe { SetTimer(Some(self.window), CLICK_WATCH, CLICK_WATCH_MS, None) };
            }
        } else if !needed && self.click_block.take().is_some() {
            let _ = unsafe { KillTimer(Some(self.window), CLICK_WATCH) };
        }
    }

    /// Runs the taps that are over. The taps are borrowed only while one is
    /// taken, because replaying a click runs the mouse hook.
    fn finish_singles(&mut self, now: Option<Instant>) {
        // A click would land where the cursor is frozen, or in the window
        // switcher, which is open for as long as its slide lasts.
        let clicks = self.freeze.is_none() && !self.sliding;
        while let Some(single) = cursor::with_taps(|taps| taps.pending_single(now, clicks)) {
            match single {
                Single::Action(spot) => self.actions.tap(spot, Gesture::Tap, &self.here),
                Single::Click(button) => crate::keys::click(button),
            }
        }
    }

    /// Takes the hook away when it is no longer needed, or when reports stop.
    fn on_click_watch(&mut self) {
        let paused = self.tray.is_paused();
        let silent = self.last_report.elapsed() > SILENCE;
        cursor::with_taps(|taps| {
            // A pause waits for the lift that makes up for a blocked click.
            if silent || (paused && !taps.holds_click()) {
                taps.reset();
            }
        });
        // Even while paused or where gestures are off, because the tap was made
        // before, and its click is blocked already.
        self.finish_singles(Some(Instant::now()));
        self.watch_clicks(Instant::now());
    }

    /// Runs once when a finger first lands. The program in front decides the
    /// settings until the finger lifts.
    fn on_touch(&mut self, pad: usize) {
        self.reload_settings();
        let (app, here) = settings_in_front(&self.config, &mut self.products);
        // A waiting tap runs with the settings it was made under.
        if here != self.here {
            self.finish_singles(None);
        }
        self.disabled_here = app.is_some_and(|i| !self.config.apps[i].gestures);
        self.pads[pad].recognizer.set_strips(strips(&here));
        cursor::with_taps(|taps| {
            taps.widths = here.corner_widths;
            taps.hold_tenths = here.hold_tenths;
            let corners = [
                crate::gesture::Corner::TopLeft,
                crate::gesture::Corner::TopRight,
                crate::gesture::Corner::BottomLeft,
                crate::gesture::Corner::BottomRight,
            ];
            taps.doubles = corners.map(|c| here.enabled(Spot::Corner(c), Gesture::DoubleTap));
            taps.holds = corners.map(|c| here.enabled(Spot::Corner(c), Gesture::Hold));
            taps.double_only = corners
                .map(|c| !here.enabled(Spot::Corner(c), Gesture::Tap) && taps.doubles[c as usize]);
            taps.hold_only = corners
                .map(|c| !here.enabled(Spot::Corner(c), Gesture::Tap) && !taps.doubles[c as usize]);
        });
        self.here = here;
    }

    /// Reads the settings file if it changed. Wrong settings are reported and
    /// the previous ones stay in use. A touch in progress keeps the settings it
    /// began with, and the next one takes the new ones.
    fn reload_settings(&mut self) {
        match self.file.as_mut().and_then(ConfigFile::read_if_changed) {
            Some(Ok(config)) => {
                self.config = config;
                self.actions.choose_view(self.config.live_switcher);
                self.update_startup();
                self.tray.check_for_updates(self.config.check_for_updates);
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
                cursor::with_taps(Taps::slide_started);
                // The tap that the slide ended runs while the cursor is free.
                self.finish_singles(Some(received));
                self.sliding = true;
                self.hold_cursor();
                unsafe { SetTimer(Some(self.window), WATCHDOG, WATCHDOG_MS, None) };
                let length = self.pads[pad].edge_length(edge);
                self.actions.begin(edge, length, &self.here);
            }
            Event::Moved { mm, from_edge } => {
                self.hold_cursor();
                self.actions.add(mm, from_edge, received);
            }
            Event::Ended | Event::Cancelled => {
                self.sliding = false;
                self.freeze = None;
                if event == Event::Ended {
                    self.actions.end();
                } else {
                    self.actions.cancel();
                }
                let _ = unsafe { KillTimer(Some(self.window), WATCHDOG) };
                println!(
                    "Slide {}. Slowest touch update so far: {:.2} ms",
                    if event == Event::Ended {
                        "ended"
                    } else {
                        "cancelled"
                    },
                    self.slowest_update.as_secs_f64() * 1000.0
                );
            }
        }
    }

    fn hold_cursor(&mut self) {
        if self.freeze.is_none() {
            self.freeze = MouseHook::freeze()
                .inspect_err(|e| eprintln!("Could not freeze the cursor: {e}"))
                .ok();
        }
    }

    /// Frees the cursor if reports stop, and cancels the slide if they stay
    /// gone or the app is paused.
    fn on_watchdog(&mut self) {
        let paused = self.tray.is_paused();
        match watchdog_action(
            self.sliding,
            self.freeze.is_some(),
            paused,
            self.last_report.elapsed(),
        ) {
            Watchdog::Nothing => {}
            Watchdog::Unfreeze => {
                self.freeze = None;
                println!("No touch reports for {SILENCE:?}, so the cursor is free again.");
            }
            Watchdog::Cancel => {
                self.freeze = None;
                self.sliding = false;
                for pad in &mut self.pads {
                    pad.recognizer.cancel();
                }
                self.actions.cancel();
                let _ = unsafe { KillTimer(Some(self.window), WATCHDOG) };
                if paused {
                    println!("Paused during a slide, so the slide was cancelled.");
                } else {
                    println!(
                        "No touch reports for {CANCEL_SILENCE:?}, so the slide was cancelled."
                    );
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Watchdog {
    Nothing,
    Unfreeze,
    Cancel,
}

/// Decides what the watchdog timer does during a slide.
fn watchdog_action(sliding: bool, frozen: bool, paused: bool, silence: Duration) -> Watchdog {
    if !sliding {
        return Watchdog::Nothing;
    }
    if paused || silence >= CANCEL_SILENCE {
        Watchdog::Cancel
    } else if frozen && silence > SILENCE {
        Watchdog::Unfreeze
    } else {
        Watchdog::Nothing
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
            products
                .entry(program.path.clone())
                .or_insert_with(|| program.product())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_unfreezes_then_cancels_after_silence_or_pause() {
        let ms = Duration::from_millis;
        // Does nothing when not sliding.
        assert_eq!(
            watchdog_action(false, false, true, CANCEL_SILENCE),
            Watchdog::Nothing
        );
        // Active slide with recent reports.
        assert_eq!(
            watchdog_action(true, true, false, ms(200)),
            Watchdog::Nothing
        );
        assert_eq!(
            watchdog_action(true, true, false, SILENCE),
            Watchdog::Nothing
        );
        // After 500 ms the cursor unfreezes once.
        assert_eq!(
            watchdog_action(true, true, false, ms(600)),
            Watchdog::Unfreeze
        );
        assert_eq!(
            watchdog_action(true, false, false, ms(1000)),
            Watchdog::Nothing
        );
        // After 3 seconds the slide cancels, even though the cursor is already free.
        assert_eq!(
            watchdog_action(true, false, false, CANCEL_SILENCE),
            Watchdog::Cancel
        );
        assert_eq!(
            watchdog_action(true, true, false, CANCEL_SILENCE),
            Watchdog::Cancel
        );
        // Pausing cancels immediately, even with recent reports.
        assert_eq!(watchdog_action(true, true, true, ms(0)), Watchdog::Cancel);
        assert_eq!(
            watchdog_action(true, false, true, ms(100)),
            Watchdog::Cancel
        );
    }
}
