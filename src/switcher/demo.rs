//! `touchpad switcher-demo` plays a slide without a finger, to look at the deck
//! and to measure it. These can follow in any order:
//!
//! - `row` plays it in View 2, the row of windows.
//! - `switch` switches to the second window at the end instead of cancelling.
//! - `3000,0` shows the deck on the screen that has this point.

use std::thread;
use std::time::Duration;

use super::Switcher;
use super::previews::Shared;
use crate::live_switcher;

pub const ARGUMENT: &str = "switcher-demo";

/// About as often as a touchpad reports.
const REPORT: Duration = Duration::from_millis(8);

/// Each part of the slide: the cards it moves by, and the seconds it takes.
const SLIDE: [(f32, f32); 8] = [
    (0.0, 0.5),
    (1.0, 0.25),
    (0.0, 0.4),
    (3.0, 0.8),
    (0.4, 0.3),
    (0.0, 0.5),
    (-6.4, 1.6),
    (3.0, 0.7),
];

pub fn run(options: &[String]) {
    let point = options.iter().find_map(|option| {
        let (x, y) = option.split_once(',')?;
        Some((x.parse().ok()?, y.parse().ok()?))
    });
    let switch = options.iter().any(|option| option == "switch");
    if options.iter().any(|option| option == "row") {
        let previews = Shared::default();
        let view_1 = Switcher::spawn_at(point, previews.clone());
        let row = live_switcher::Switcher::start(view_1, previews, point);
        row.prepare();
        thread::sleep(Duration::from_millis(80));
        row.begin();
        play(|cards| row.add(cards));
        if switch {
            row.end();
        } else {
            row.cancel();
        }
        thread::sleep(Duration::from_millis(900));
        return;
    }
    let switcher = Switcher::spawn_at(point, Default::default());
    switcher.prepare();
    thread::sleep(Duration::from_millis(80));
    switcher.begin();
    play(|cards| switcher.add(cards));
    if switch {
        switcher.end();
    } else {
        switcher.cancel();
    }
    // Long enough for the last animation and its report.
    thread::sleep(Duration::from_millis(900));
}

/// Slides the finger as `SLIDE` says, one report at a time.
fn play(mut add: impl FnMut(f32)) {
    for (cards, seconds) in SLIDE {
        let reports = (seconds / REPORT.as_secs_f32()) as u32;
        for _ in 0..reports {
            if cards != 0.0 {
                add(cards / reports as f32);
            }
            thread::sleep(REPORT);
        }
    }
}
