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

use crate::brightness::Brightness;
use crate::cursor::Freeze;
use crate::level::Level;
use crate::volume::Volume;

const CALLS: usize = 100;

pub fn run() -> Result<()> {
    println!("Changing each level by 1% and back, {CALLS} times.");
    measure("volume", 10.0, Volume::open()?)?;
    measure("brightness", 30.0, Brightness::open()?)?;
    check_freeze()
}

fn measure(name: &str, limit_ms: f64, mut device: impl Level) -> Result<()> {
    let start = device.get()?;
    let other = if start > 0.5 {
        start - 0.01
    } else {
        start + 0.01
    };
    let mut times = Vec::with_capacity(CALLS);
    let mut result = Ok(());
    for i in 0..CALLS {
        let begin = Instant::now();
        result = device.set(if i % 2 == 0 { other } else { start });
        times.push(begin.elapsed().as_secs_f64() * 1000.0);
        if result.is_err() {
            break;
        }
    }
    let changed = device.set(other).and_then(|()| device.get());
    device.set(start)?;
    result?;
    let works = (changed? - other).abs() < 0.005;

    times.sort_by(f64::total_cmp);
    let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
    println!(
        "{name}: median {:.1} ms, 95% under {:.1} ms, slowest {:.1} ms (limit {limit_ms} ms), level {}",
        at(0.5),
        at(0.95),
        at(1.0),
        if works { "changes" } else { "DOES NOT CHANGE" }
    );
    Ok(())
}

/// Moves the mouse with synthetic input, first frozen and then free.
fn check_freeze() -> Result<()> {
    let start = cursor()?;
    let begin = Instant::now();
    let freeze = Freeze::start()?;
    let install = begin.elapsed();
    nudge(40);
    let frozen = cursor()?;
    drop(freeze);
    nudge(40);
    let free = cursor()?;
    nudge(-40);
    println!(
        "cursor: {} during a freeze, {} after it (starting a freeze took {:.2} ms)",
        if frozen == start { "still" } else { "MOVED" },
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
    while begin.elapsed() < Duration::from_millis(100) {
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        thread::sleep(Duration::from_millis(1));
    }
}
