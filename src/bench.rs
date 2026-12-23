//! Measures the speed limits in docs/plan.md and checks the cursor freeze.

use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetCursorPos, MSG, PM_REMOVE, PeekMessageW,
};
use windows::core::Result;

use crate::app::{Products, settings_in_front};
use crate::brightness::Brightness;
use crate::config::{Action, App, Config};
use crate::cursor::Freeze;
use crate::external::External;
use crate::level::Level;
use crate::volume::Volume;
use crate::{display, foreground};

const CHANGES: usize = 100;
/// The limit for handling one touch update, which includes the lookup.
const LOOKUP_LIMIT: Duration = Duration::from_millis(1);

pub fn run() -> Result<()> {
    println!("Changing each level by 1% and back, {CHANGES} times.");
    measure("volume", 10.0, Volume::open()?)?;
    measure("brightness", 30.0, Brightness::open()?)?;
    match External::open() {
        Ok(monitors) => measure_external(monitors)?,
        Err(e) => println!("external monitor: not available ({e})"),
    }
    time_check("laptop screen on", display::laptop_screen_is_on);
    match time_lookup() {
        Some((first, repeated)) => println!(
            "settings of the program in front: first {:.3} ms, repeated at most {:.3} ms (limit {:.0} ms)",
            first.as_secs_f64() * 1000.0,
            repeated.as_secs_f64() * 1000.0,
            LOOKUP_LIMIT.as_secs_f64() * 1000.0
        ),
        None => println!("settings of the program in front: no program is in front"),
    }
    check_freeze()
}

/// Times each change until the new level reads back, because Windows can return
/// from a brightness call before the screen changes.
fn measure(name: &str, limit_ms: f64, mut device: impl Level) -> Result<()> {
    let start = device.get()?;
    let other = if start > 0.5 {
        start - 0.01
    } else {
        start + 0.01
    };
    let times: Result<Vec<_>> = (0..CHANGES)
        .map(|i| time_change(&mut device, if i % 2 == 0 { other } else { start }))
        .collect();
    device.set(start)?;

    let mut times = times?;
    times.sort_by(f64::total_cmp);
    let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
    println!(
        "{name}: median {:.1} ms, 95% under {:.1} ms, slowest {:.1} ms (limit {limit_ms} ms)",
        at(0.5),
        at(0.95),
        at(1.0)
    );
    Ok(())
}

/// Times the calls separately, because reading a monitor back is slow.
fn measure_external(mut monitors: External) -> Result<()> {
    let ms = |begin: Instant| begin.elapsed().as_secs_f64() * 1000.0;
    let begin = Instant::now();
    let start = monitors.get()?;
    let read = ms(begin);
    let other = if start > 0.5 {
        start - 0.05
    } else {
        start + 0.05
    };
    let begin = Instant::now();
    let changed = monitors.set(other);
    let write = ms(begin);
    let seen = changed.and_then(|()| monitors.get());
    monitors.set(start)?;
    println!(
        "external monitor: read {read:.0} ms, change {write:.0} ms, level {}",
        if (seen? - other).abs() < 0.011 {
            "changes"
        } else {
            "DOES NOT CHANGE"
        }
    );
    Ok(())
}

fn time_check<T: std::fmt::Debug>(name: &str, check: impl Fn() -> T) {
    let mut slowest = Duration::ZERO;
    for _ in 0..CHANGES {
        let begin = Instant::now();
        check();
        slowest = slowest.max(begin.elapsed());
    }
    println!(
        "{name}: {:?} (slowest check {:.2} ms)",
        check(),
        slowest.as_secs_f64() * 1000.0
    );
}

/// Times what the app does when a finger lands, with an entry that names the
/// product of the program in front. Returns the first lookup, which reads the
/// version information, and the slowest of the repeated ones.
fn time_lookup() -> Option<(Duration, Duration)> {
    let program = foreground::program()?;
    let mut entry = App::new(program.name(), program.product());
    entry.gestures = false;
    entry.bottom.action = Some(Action::Zoom);
    let mut config = Config::default();
    config.apps = vec![App::new("other.exe".into(), None), entry];

    let mut products = Products::new();
    let begin = Instant::now();
    let (found, _) = settings_in_front(&config, &mut products);
    let first = begin.elapsed();
    if found != Some(1) {
        // Another program came to the front in the meantime.
        return None;
    }
    let mut slowest = Duration::ZERO;
    for _ in 0..CHANGES {
        let begin = Instant::now();
        settings_in_front(&config, &mut products);
        slowest = slowest.max(begin.elapsed());
    }
    Some((first, slowest))
}

/// Returns milliseconds, or infinity if the level never changed.
fn time_change(device: &mut impl Level, target: f64) -> Result<f64> {
    let begin = Instant::now();
    device.set(target)?;
    while (device.get()? - target).abs() > 0.005 {
        if begin.elapsed() > Duration::from_millis(500) {
            return Ok(f64::INFINITY);
        }
    }
    Ok(begin.elapsed().as_secs_f64() * 1000.0)
}

/// Moves the mouse with synthetic input, first frozen and then free.
fn check_freeze() -> Result<()> {
    let start = cursor()?;
    let begin = Instant::now();
    let freeze = Freeze::start()?;
    let install = begin.elapsed();
    // Every move goes the same way, so any that slip through add up.
    let mut slipped = 0;
    let mut frozen = start;
    for _ in 0..CHANGES {
        nudge(2);
        let now = cursor()?;
        slipped += usize::from(now != frozen);
        frozen = now;
    }
    drop(freeze);
    nudge(40);
    let free = cursor()?;
    nudge(-40);
    println!(
        "cursor: {slipped} of {CHANGES} moves slipped through a freeze, and it {} after it (starting a freeze took {:.2} ms)",
        if free != frozen { "moves" } else { "STUCK" },
        install.as_secs_f64() * 1000.0
    );
    Ok(())
}

fn cursor() -> Result<POINT> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point)? };
    Ok(point)
}

fn nudge(dx: i32) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dwFlags: MOUSEEVENTF_MOVE,
                ..Default::default()
            },
        },
    };
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    // The hook runs only while this thread handles messages.
    let begin = Instant::now();
    let mut message = MSG::default();
    while begin.elapsed() < Duration::from_millis(10) {
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the program in front and sends no input. Run it with
    /// `cargo test --release lookup_speed -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures the program in front"]
    fn lookup_speed() {
        let (first, slowest) = time_lookup().expect("no program is in front");
        let program = foreground::program().unwrap();
        println!(
            "{} ({:?}): first {:.3} ms, repeated at most {:.3} ms",
            program.name(),
            program.product(),
            first.as_secs_f64() * 1000.0,
            slowest.as_secs_f64() * 1000.0
        );
        assert!(slowest < LOOKUP_LIMIT);
    }
}
