//! `touchpad switcher-demo` plays a slide without a finger, to look at the deck
//! and to measure it. These can follow in any order:
//!
//! - `switch` switches to the second window at the end instead of cancelling.
//! - `3000,0` shows the deck on the screen that has this point.

use std::thread;
use std::time::Duration;

use super::Switcher;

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
    let switcher = Switcher::spawn_at(point);
    switcher.prepare();
    thread::sleep(Duration::from_millis(80));
    switcher.begin();
    play(&switcher);
    if switch {
        switcher.end();
    } else {
        switcher.cancel();
    }
    // Long enough for the last animation and its report.
    thread::sleep(Duration::from_millis(900));
}

/// Slides the finger as `SLIDE` says, one report at a time.
fn play(switcher: &Switcher) {
    for (cards, seconds) in SLIDE {
        let reports = (seconds / REPORT.as_secs_f32()) as u32;
        for _ in 0..reports {
            if cards != 0.0 {
                switcher.add(cards / reports as f32);
            }
            thread::sleep(REPORT);
        }
    }
}
