//! Runs the action chosen for an edge.

use std::time::Instant;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_LEFT, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PREV_TRACK, VK_RIGHT,
};

use crate::brightness::Brightness;
use crate::config::{Action, Config, Screen};
use crate::display;
use crate::external::External;
use crate::gesture::Edge;
use crate::keys;
use crate::level::Slider;
use crate::volume::Volume;

/// How far the finger moves for each key press or wheel notch.
const STEP_MM: f64 = 8.0;

/// The part of an edge that covers 0 to 100%. A finger cannot use the full
/// length, because it has to start and stop on the pad.
const FULL_SLIDE: f64 = 0.85;

pub struct Actions {
    volume: Slider,
    laptop: Slider,
    external: Slider,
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
    Keys { keys: KeyPair, steps: Steps },
    Track { steps: Steps, done: bool },
    Scroll { horizontal: bool, steps: Steps },
    Zoom { steps: Steps },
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
        Self {
            volume: Slider::spawn("volume", Volume::open),
            laptop: Slider::spawn("brightness", Brightness::open),
            external: Slider::spawn("external brightness", External::open),
            slide: None,
        }
    }

    pub fn begin(&mut self, edge: Edge, edge_mm: f64, config: &Config) {
        let settings = config.edge(edge);
        let steps = Steps::new(STEP_MM);
        let kind = match settings.action {
            Action::Volume => {
                self.volume.begin();
                Kind::Volume
            }
            Action::Brightness => {
                let (laptop, external) =
                    screens(config.brightness_screen, display::laptop_screen_is_on());
                if laptop {
                    self.laptop.begin();
                }
                if external {
                    self.external.begin();
                }
                Kind::Brightness { laptop, external }
            }
            Action::VideoSeek => Kind::Keys {
                keys: KeyPair {
                    forward: vec![VK_RIGHT],
                    back: vec![VK_LEFT],
                },
                steps,
            },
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
            Action::Track => Kind::Track { steps, done: false },
            Action::Scroll => Kind::Scroll {
                horizontal: edge == Edge::Bottom,
                steps: Steps::new(STEP_MM / f64::from(keys::NOTCH)),
            },
            Action::Zoom => Kind::Zoom { steps },
            Action::Off => return,
        };
        self.slide = Some(Slide {
            kind,
            scale: settings.sensitivity * if settings.reversed { -1.0 } else { 1.0 },
            full_mm: edge_mm * FULL_SLIDE,
        });
    }

    pub fn add(&mut self, finger_mm: f64, received: Instant) {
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
            Kind::Keys { keys, steps } => keys.press(steps.take(mm)),
            Kind::Track { steps, done } => {
                let steps = steps.take(mm);
                if steps != 0 && !*done {
                    *done = true;
                    keys::press(&[if steps > 0 {
                        VK_MEDIA_NEXT_TRACK
                    } else {
                        VK_MEDIA_PREV_TRACK
                    }]);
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
        }
    }

    pub fn end(&mut self) {
        self.slide = None;
    }
}

/// Whether to change the laptop screen and the external monitors. If the laptop
/// screen is off, the external monitors take its place.
fn screens(choice: Screen, laptop_on: bool) -> (bool, bool) {
    let laptop = choice != Screen::External && laptop_on;
    let external = choice != Screen::Laptop || !laptop_on;
    (laptop, external)
}

/// Turns movement into whole steps and carries the remainder over.
struct Steps {
    size_mm: f64,
    remainder: f64,
}

impl Steps {
    fn new(size_mm: f64) -> Self {
        Self {
            size_mm,
            remainder: 0.0,
        }
    }

    fn take(&mut self, mm: f64) -> i32 {
        self.remainder += mm;
        let steps = (self.remainder / self.size_mm).trunc();
        self.remainder -= steps * self.size_mm;
        steps as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_movements_add_up_to_a_step() {
        let mut steps = Steps::new(8.0);
        assert_eq!(steps.take(5.0), 0);
        assert_eq!(steps.take(5.0), 1);
        assert_eq!(steps.take(-18.0), -2);
    }

    #[test]
    fn brightness_uses_the_external_monitor_when_the_laptop_screen_is_off() {
        assert_eq!(screens(Screen::Laptop, true), (true, false));
        assert_eq!(screens(Screen::Laptop, false), (false, true));
        assert_eq!(screens(Screen::External, true), (false, true));
        assert_eq!(screens(Screen::Both, true), (true, true));
        assert_eq!(screens(Screen::Both, false), (false, true));
    }
}
