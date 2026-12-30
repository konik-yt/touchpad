//! Runs the actions chosen for slides and taps.

use std::time::Instant;

use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_MEDIA_PLAY_PAUSE};

use crate::bar::{Bar, Source};
use crate::brightness::Brightness;
use crate::config::{Action, Config, Screen, TapAction};
use crate::display;
use crate::external::External;
use crate::gesture::{Corner, Edge, Spot};
use crate::keys;
use crate::level::Slider;
use crate::live_switcher;
use crate::media::Media;
use crate::switcher::Switcher;
use crate::switcher::previews::Shared;
use crate::volume::Volume;

/// How far the finger moves for each key press or wheel notch.
pub const STEP_MM: f64 = 8.0;

/// How far the finger moves to advance by one window.
const WINDOW_MM: f64 = 10.0;

/// The part of an edge that covers 0 to 100%, or a whole video. A finger cannot use the full
/// length, because it has to start and stop on the pad.
const FULL_SLIDE: f64 = 0.85;

/// How far past the strip a finger can drift before a video slide slows down.
const DRIFT_MM: f64 = 8.0;

/// The distance that halves the speed of a video slide.
const HALF_SPEED_MM: f64 = 7.0;

/// The lowest speed of a video slide, so it never seems stuck.
const MIN_VIDEO_SPEED: f64 = 1.0 / 32.0;

pub struct Actions {
    volume: Slider,
    laptop: Slider,
    external: Slider,
    media: Media,
    switcher: Switcher,
    /// View 2, once a slide needs it. It gives the slide to View 1 if it cannot
    /// show it.
    live_switcher: Option<live_switcher::Switcher>,
    /// View 1 is chosen, so View 2 goes as soon as no slide runs.
    view_1_chosen: bool,
    /// The small pictures that both views keep.
    previews: Shared,
    bar: Bar,
    slide: Option<Slide>,
}

/// The slide in progress.
struct Slide {
    kind: Kind,
    /// Converts finger movement to action movement, in millimetres.
    scale: f64,
    /// The movement in millimetres that covers 0 to 100%.
    full_mm: f64,
}

enum Kind {
    Volume,
    Brightness { laptop: bool, external: bool },
    Video { width_mm: f64 },
    Keys { keys: KeyPair, steps: Steps },
    Track { steps: Steps, done: bool },
    Scroll { horizontal: bool, steps: Steps },
    Zoom { steps: Steps },
    Windows,
    LiveWindows,
}

struct KeyPair {
    forward: Vec<VIRTUAL_KEY>,
    back: Vec<VIRTUAL_KEY>,
}

impl KeyPair {
    fn press(&self, steps: i32) {
        let keys = if steps > 0 { &self.forward } else { &self.back };
        for _ in 0..steps.abs() {
            keys::press(keys);
        }
    }
}

impl Actions {
    pub fn new() -> Self {
        let bar = Bar::spawn();
        let show = |source| move |level| bar.level(source, level);
        let previews = Shared::default();
        Self {
            volume: Slider::spawn("volume", Volume::open, show(Source::Volume)),
            laptop: Slider::spawn("brightness", Brightness::open, show(Source::Laptop)),
            external: Slider::spawn(
                "external brightness",
                External::open,
                show(Source::External),
            ),
            media: Media::spawn(
                move |position, length| bar.time(position, length),
                move |forward| bar.no_track(forward),
            ),
            switcher: Switcher::spawn(previews.clone()),
            live_switcher: None,
            view_1_chosen: false,
            previews,
            bar,
            slide: None,
        }
    }

    /// Prepares the window switcher if the pending touch could start it.
    pub fn prepare(&mut self, config: &Config, edges: [Option<Edge>; 2]) {
        if !needs_switcher(config, edges) {
            return;
        }
        if !config.live_switcher {
            self.switcher.prepare();
        } else if !self.view_1_chosen {
            self.live_switcher().prepare();
        }
    }

    fn live_switcher(&mut self) -> &live_switcher::Switcher {
        self.live_switcher.get_or_insert_with(|| {
            live_switcher::Switcher::start(
                self.switcher.clone(),
                self.previews.clone(),
                display::test_point(),
            )
        })
    }

    /// Takes note of the view that the settings file names. Choosing View 1
    /// releases View 2 and the kept pictures.
    pub fn choose_view(&mut self, live_switcher: bool) {
        self.view_1_chosen = !live_switcher;
        self.release_view_2();
    }

    /// A slide ends in the view it began in, so View 2 stays while one runs.
    fn release_view_2(&mut self) {
        if self.view_1_chosen && self.slide.is_none() {
            self.live_switcher = None;
        }
    }

    pub fn begin(&mut self, edge: Edge, edge_mm: f64, config: &Config) {
        // A slide on a second touchpad can start before the first one ends, and
        // the deck must not stay open.
        self.cancel();
        let settings = config.edge(edge);
        let show = |source| self.bar.begin(edge, config.level_bar.then_some(source));
        let steps = Steps::new(STEP_MM);
        let kind = match settings.action {
            Action::Volume => {
                show(Source::Volume);
                self.volume.begin();
                Kind::Volume
            }
            Action::Brightness => {
                let (laptop, external) =
                    screens(config.brightness_screen, display::laptop_screen_is_on());
                show(if laptop {
                    Source::Laptop
                } else {
                    Source::External
                });
                if laptop {
                    self.laptop.begin();
                }
                if external {
                    self.external.begin();
                }
                Kind::Brightness { laptop, external }
            }
            Action::VideoSeek => {
                show(Source::Video);
                self.media.begin(edge_mm * FULL_SLIDE);
                Kind::Video {
                    width_mm: settings.width_mm,
                }
            }
            Action::Shortcuts => {
                let (Some(forward), Some(back)) = (&settings.forward, &settings.back) else {
                    return;
                };
                Kind::Keys {
                    keys: KeyPair {
                        forward: forward.keys.clone(),
                        back: back.keys.clone(),
                    },
                    steps,
                }
            }
            Action::Track => {
                show(Source::NoTrack);
                Kind::Track { steps, done: false }
            }
            Action::Scroll => Kind::Scroll {
                horizontal: edge.is_level(),
                steps: Steps::new(STEP_MM / f64::from(keys::NOTCH)),
            },
            Action::Zoom => Kind::Zoom { steps },
            Action::Windows if config.live_switcher => {
                self.bar.begin(edge, None);
                self.live_switcher().begin();
                Kind::LiveWindows
            }
            Action::Windows => {
                self.bar.begin(edge, None);
                self.switcher.begin();
                Kind::Windows
            }
            Action::Off => return,
        };
        self.slide = Some(Slide {
            kind,
            scale: settings.sensitivity * if settings.reversed { -1.0 } else { 1.0 },
            full_mm: edge_mm * FULL_SLIDE,
        });
    }

    /// Runs the action of a tap at a spot. `config` holds the settings for the
    /// program in front.
    pub fn tap(&mut self, spot: Spot, gesture: crate::config::Gesture, config: &Config) {
        let edge = bar_edge(spot);
        let show = |source| self.bar.begin(edge, config.level_bar.then_some(source));
        match config.action(spot, gesture) {
            TapAction::Mute => {
                show(Source::Volume);
                self.volume.toggle_mute();
                // The bar stays for a second, as after a slide.
                self.bar.end();
            }
            TapAction::Next | TapAction::Previous => {
                show(Source::NoTrack);
                self.media
                    .skip(*config.action(spot, gesture) == TapAction::Next);
                self.bar.end();
            }
            TapAction::SeekForward(seconds) | TapAction::SeekBackward(seconds) => {
                show(Source::Video);
                if matches!(config.action(spot, gesture), TapAction::SeekForward(_)) {
                    self.media.seek_forward(*seconds);
                } else {
                    self.media.seek_backward(*seconds);
                }
                self.bar.end();
            }
            TapAction::PlayPause => keys::press(&[VK_MEDIA_PLAY_PAUSE]),
            TapAction::Shortcut(shortcut) => keys::press(&shortcut.keys),
            TapAction::Off => {}
        }
    }

    /// `from_edge` is the distance of the finger from the edge in millimetres.
    pub fn add(&mut self, finger_mm: f64, from_edge: f64, received: Instant) {
        let Some(slide) = &mut self.slide else {
            return;
        };
        let mm = finger_mm * slide.scale;
        let level = mm / slide.full_mm;
        match &mut slide.kind {
            Kind::Volume => self.volume.add(level, received),
            Kind::Brightness { laptop, external } => {
                if *laptop {
                    self.laptop.add(level, received);
                }
                if *external {
                    self.external.add(level, received);
                }
            }
            Kind::Video { width_mm } => self.media.add(mm, video_speed(from_edge, *width_mm)),
            Kind::Keys { keys, steps } => keys.press(steps.take(mm)),
            Kind::Track { steps, done } => {
                let steps = steps.take(mm);
                if steps != 0 && !*done {
                    *done = true;
                    self.media.skip(steps > 0);
                }
            }
            Kind::Scroll { horizontal, steps } => {
                let amount = steps.take(mm);
                if amount != 0 {
                    keys::scroll(amount, *horizontal);
                }
            }
            Kind::Zoom { steps } => {
                let notches = steps.take(mm);
                if notches != 0 {
                    keys::zoom(notches);
                }
            }
            Kind::Windows => self.switcher.add((mm / WINDOW_MM) as f32),
            Kind::LiveWindows => {
                if let Some(switcher) = &self.live_switcher {
                    switcher.add((mm / WINDOW_MM) as f32);
                }
            }
        }
    }

    pub fn end(&mut self) {
        self.finish(false);
    }

    pub fn cancel(&mut self) {
        self.finish(true);
    }

    fn finish(&mut self, cancelled: bool) {
        match self.slide.take().map(|s| s.kind) {
            Some(
                Kind::Volume | Kind::Brightness { .. } | Kind::Video { .. } | Kind::Track { .. },
            ) => {
                self.bar.end();
            }
            Some(Kind::Windows) => {
                if cancelled {
                    self.switcher.cancel();
                } else {
                    self.switcher.end();
                }
            }
            Some(Kind::LiveWindows) => {
                if let Some(switcher) = &self.live_switcher {
                    if cancelled {
                        switcher.cancel();
                    } else {
                        switcher.end();
                    }
                }
            }
            _ => {}
        }
        self.release_view_2();
    }
}

fn needs_switcher(config: &Config, edges: [Option<Edge>; 2]) -> bool {
    edges
        .into_iter()
        .flatten()
        .any(|edge| config.edge(edge).action == Action::Windows)
}

/// The side of the screen for the bar of a tap. A corner uses its left or right
/// side.
fn bar_edge(spot: Spot) -> Edge {
    match spot {
        Spot::Edge(edge) => edge,
        Spot::Corner(Corner::TopLeft | Corner::BottomLeft) => Edge::Left,
        Spot::Corner(Corner::TopRight | Corner::BottomRight) => Edge::Right,
    }
}

/// Whether to change the laptop screen and the external monitors. If the laptop
/// screen is off, the external monitors take its place.
fn screens(choice: Screen, laptop_on: bool) -> (bool, bool) {
    let laptop = choice != Screen::External && laptop_on;
    let external = choice != Screen::Laptop || !laptop_on;
    (laptop, external)
}

/// The speed of a video slide. It drops as the finger moves away from the edge,
/// because 1 mm of a long video is too much to hit an exact spot.
fn video_speed(from_edge: f64, width_mm: f64) -> f64 {
    let beyond = (from_edge - width_mm - DRIFT_MM).max(0.0);
    0.5_f64.powf(beyond / HALF_SPEED_MM).max(MIN_VIDEO_SPEED)
}

/// Turns movement into whole steps and carries the remainder over.
pub struct Steps {
    size_mm: f64,
    remainder: f64,
}

impl Steps {
    pub fn new(size_mm: f64) -> Self {
        Self {
            size_mm,
            remainder: 0.0,
        }
    }

    pub fn take(&mut self, mm: f64) -> i32 {
        self.remainder += mm;
        let steps = (self.remainder / self.size_mm).trunc();
        self.remainder -= steps * self.size_mm;
        steps as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gesture::{Contact, Event, Recognizer, Strips};

    #[test]
    fn small_movements_add_up_to_a_step() {
        let mut steps = Steps::new(8.0);
        assert_eq!(steps.take(5.0), 0);
        assert_eq!(steps.take(5.0), 1);
        assert_eq!(steps.take(-18.0), -2);
    }

    #[test]
    fn video_speed_is_unchanged_near_the_edge() {
        for width in [3.0, 8.0, 30.0] {
            for from_edge in [0.0, width, width + 8.0] {
                assert_eq!(video_speed(from_edge, width), 1.0, "{from_edge} {width}");
            }
        }
    }

    #[test]
    fn video_speed_halves_every_7_mm_down_to_a_limit() {
        for width in [3.0, 8.0, 30.0] {
            for (beyond, speed) in [
                (7.0, 0.5),
                (14.0, 0.25),
                (35.0, 1.0 / 32.0),
                (500.0, 1.0 / 32.0),
            ] {
                let from_edge = width + 8.0 + beyond;
                assert_eq!(video_speed(from_edge, width), speed, "{from_edge} {width}");
            }
        }
        // It changes smoothly, not in steps.
        assert!((video_speed(19.5, 8.0) - 0.5_f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn video_speed_never_rises_with_the_distance() {
        let speeds: Vec<_> = (0..1200)
            .map(|i| video_speed(f64::from(i) / 10.0, 8.0))
            .collect();
        assert!(speeds.is_sorted_by(|a, b| a >= b));
    }

    #[test]
    fn a_slide_out_along_and_back_adds_up() {
        let strips = Strips {
            bottom: Some(8.0),
            ..Strips::default()
        };
        let mut recognizer = Recognizer::new(117.0, 72.0, strips);
        let mut total = 0.0;
        for (x, y) in [
            (20.0, 70.0),
            (23.0, 70.0),
            (33.0, 70.0), // 10 mm at full speed
            (33.0, 49.0), // away from the edge
            (43.0, 49.0), // 10 mm at half speed
            (43.0, 42.0), // further away
            (31.0, 42.0), // 12 mm back at a quarter of the speed
            (31.0, 70.0), // back to the edge
            (36.0, 70.0), // 5 mm at full speed
        ] {
            let event = recognizer.update(&[Contact { id: 1, x, y }], false);
            if let Some(Event::Moved { mm, from_edge }) = event {
                total += mm * video_speed(from_edge, 8.0);
            }
        }
        assert_eq!(total, 10.0 + 5.0 - 3.0 + 5.0);
    }

    #[test]
    fn the_bar_of_a_corner_is_on_its_side() {
        assert_eq!(bar_edge(Spot::Edge(Edge::Bottom)), Edge::Bottom);
        assert_eq!(bar_edge(Spot::Corner(Corner::TopLeft)), Edge::Left);
        assert_eq!(bar_edge(Spot::Corner(Corner::BottomRight)), Edge::Right);
    }

    #[test]
    fn brightness_uses_the_external_monitor_when_the_laptop_screen_is_off() {
        assert_eq!(screens(Screen::Laptop, true), (true, false));
        assert_eq!(screens(Screen::Laptop, false), (false, true));
        assert_eq!(screens(Screen::External, true), (false, true));
        assert_eq!(screens(Screen::Both, true), (true, true));
        assert_eq!(screens(Screen::Both, false), (false, true));
    }

    #[test]
    fn view_2_stays_until_the_slide_in_it_ends() {
        let mut actions = Actions::new();
        // Its thread starts, but no process until a slide asks for one.
        actions.live_switcher();
        actions.slide = Some(Slide {
            kind: Kind::LiveWindows,
            scale: 1.0,
            full_mm: 1.0,
        });
        // The settings file now says View 1.
        actions.choose_view(false);
        assert!(
            actions.live_switcher.is_some(),
            "the slide has to end there"
        );
        actions.end();
        assert!(actions.live_switcher.is_none());
    }

    #[test]
    fn switcher_prepares_only_when_a_pending_edge_has_windows() {
        let mut config = Config::default();
        assert!(!needs_switcher(&config, [None, None]));
        assert!(!needs_switcher(
            &config,
            [Some(Edge::Bottom), Some(Edge::Left)]
        ));

        config.top.action = Action::Windows;
        assert!(!needs_switcher(
            &config,
            [Some(Edge::Bottom), Some(Edge::Left)]
        ));
        assert!(needs_switcher(&config, [Some(Edge::Top), Some(Edge::Left)]));
        assert!(needs_switcher(&config, [Some(Edge::Top), None]));
    }

    /// Runs each action and records what Windows receives. The hooks keep the
    /// input away from other programs. Run it with `cargo test -- --ignored`.
    #[test]
    #[ignore = "sends real input"]
    fn actions_send_the_right_input() {
        let config = |action: &str| -> Config {
            let keys = "forward = \"Ctrl+Tab\"\nback = \"Ctrl+Shift+Tab\"";
            toml::from_str(&format!("[left]\naction = \"{action}\"\n{keys}")).unwrap()
        };
        let mut actions = Actions::new();
        let mut check = |action, movements: &[f64], expected: &[&str]| {
            let mut run = || {
                capture::events(|| {
                    actions.begin(Edge::Left, 72.0, &config(action));
                    for &mm in movements {
                        actions.add(mm, 0.0, Instant::now());
                    }
                    actions.end();
                })
            };
            // Hooks miss some wheel events that Windows does deliver, so a
            // mismatch gets a few more tries.
            let mut events = run();
            for _ in 0..5 {
                if events == expected {
                    return;
                }
                events = run();
            }
            assert_eq!(events, expected, "{action} {movements:?}");
        };
        check("shortcuts", &[9.0], &["+11", "+09", "-09", "-11"]);
        check(
            "shortcuts",
            &[-9.0],
            &["+11", "+10", "+09", "-09", "-10", "-11"],
        );
        check("track", &[9.0, 30.0, -60.0], &["+B0", "-B0"]);
        check("scroll", &[4.0, -8.0], &["wheel 60", "wheel -120"]);
        check("zoom", &[-9.0], &["+11", "wheel -120", "-11"]);
        check("off", &[40.0], &[]);
    }

    mod capture {
        use std::cell::RefCell;
        use std::time::Duration;

        use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::*;

        thread_local!(static EVENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });

        pub fn events(send: impl FnOnce()) -> Vec<String> {
            unsafe {
                let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0).unwrap();
                let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), None, 0).unwrap();
                send();
                let begin = std::time::Instant::now();
                let mut message = MSG::default();
                while begin.elapsed() < Duration::from_millis(200) {
                    let _ = PeekMessageW(&mut message, None, 0, 0, PM_REMOVE);
                }
                UnhookWindowsHookEx(keys).unwrap();
                UnhookWindowsHookEx(mouse).unwrap();
            }
            EVENTS.take()
        }

        /// Real typing and clicking pass through untouched.
        unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            let event = unsafe { *(lparam.0 as *const KBDLLHOOKSTRUCT) };
            if code < 0 || !event.flags.contains(LLKHF_INJECTED) {
                return unsafe { CallNextHookEx(None, code, wparam, lparam) };
            }
            let sign = if event.flags.contains(LLKHF_UP) {
                '-'
            } else {
                '+'
            };
            // Windows reports the left or right version of each modifier.
            let key = match event.vkCode {
                0xA0 | 0xA1 => 0x10,
                0xA2 | 0xA3 => 0x11,
                key => key,
            };
            EVENTS.with_borrow_mut(|e| e.push(format!("{sign}{key:02X}")));
            LRESULT(1)
        }

        unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            if code < 0 || wparam.0 as u32 != WM_MOUSEWHEEL {
                return unsafe { CallNextHookEx(None, code, wparam, lparam) };
            }
            let event = unsafe { *(lparam.0 as *const MSLLHOOKSTRUCT) };
            let amount = (event.mouseData >> 16) as i16;
            EVENTS.with_borrow_mut(|e| e.push(format!("wheel {amount}")));
            LRESULT(1)
        }
    }
}
