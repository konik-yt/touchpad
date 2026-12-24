//! Measures the speed limits in docs/plan.md and checks the cursor freeze and
//! the click hook of taps.

use std::cell::Cell;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassW, SetForegroundWindow, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    WindowFromPoint,
};
use windows::core::{Result, w};

use crate::app::{Products, settings_in_front};
use crate::brightness::Brightness;
use crate::config::{Action, App, Config};
use crate::cursor::{ClickBlock, Freeze, with_taps};
use crate::external::External;
use crate::gesture::{Contact, Spot};
use crate::level::Level;
use crate::touchpad::Touches;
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
    check_freeze()?;
    check_taps()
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
    pump(Duration::from_millis(10));
}

fn pump(time: Duration) {
    let begin = Instant::now();
    let mut message = MSG::default();
    while begin.elapsed() < time {
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// The size of the made-up touchpad.
const PAD: (f64, f64) = (117.0, 72.0);
const AT_EDGE: (f64, f64) = (3.0, 36.0);
const AT_MIDDLE: (f64, f64) = (58.0, 36.0);

thread_local! {
    /// The presses and releases that reached the window of the tap check.
    static ARRIVED: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
}

/// Sends real clicks through the click hook after made-up taps, and says which
/// arrive. They land in a window of this check, which opens under the cursor.
fn check_taps() -> Result<()> {
    let window = click_window(cursor()?)?;
    pump(Duration::from_millis(300));
    let hook = ClickBlock::start()?;
    let tap = |place| {
        made_up_touch(Some(place), false);
        pump(Duration::from_millis(50));
        made_up_touch(None, false)
    };

    let ran = tap(AT_EDGE);
    println!("tap at the left edge: {ran:?}");
    send_click(window, "its click", false)?;

    tap(AT_MIDDLE);
    send_click(
        window,
        "the click of a tap in the middle right after it",
        true,
    )?;

    pump(Duration::from_millis(600));
    made_up_touch(Some(AT_EDGE), true);
    send_click(window, "a press of the pad at the left edge", true)?;
    made_up_touch(None, false);

    drop(hook);
    unsafe { DestroyWindow(window) }
}

/// One report of a touchpad with a finger at a place, or none.
fn made_up_touch(place: Option<(f64, f64)>, pressed: bool) -> Option<Spot> {
    let touches = Touches {
        fingers: place
            .map(|(x, y)| Contact { id: 0, x, y })
            .into_iter()
            .collect(),
        pressed,
        ..Default::default()
    };
    with_taps(|taps| taps.update(&touches, Instant::now(), false, PAD, |_| true))
}

fn click_window(at: POINT) -> Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(count_clicks),
        lpszClassName: w!("TouchpadBench"),
        hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class.lpszClassName,
            w!("touchpad bench"),
            WS_POPUP | WS_VISIBLE,
            at.x - 150,
            at.y - 100,
            300,
            200,
            None,
            None,
            None,
            None,
        )?;
        let _ = SetForegroundWindow(window);
        Ok(window)
    }
}

extern "system" fn count_clicks(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let (down, up) = match message {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => (1, 0),
        WM_LBUTTONUP | WM_RBUTTONUP => (0, 1),
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    };
    let (downs, ups) = ARRIVED.get();
    ARRIVED.set((downs + down, ups + up));
    LRESULT(0)
}

/// Sends a left click, unless it could land in another program, and prints
/// whether it arrived.
fn send_click(window: HWND, name: &str, arrives: bool) -> Result<()> {
    if unsafe { WindowFromPoint(cursor()?) } != window {
        println!("{name}: not sent, because another window is under the cursor");
        return Ok(());
    }
    ARRIVED.set((0, 0));
    send_button(MOUSEEVENTF_LEFTDOWN);
    send_button(MOUSEEVENTF_LEFTUP);
    let arrived = ARRIVED.get();
    let result = match arrived {
        (0, 0) => "blocked",
        (1, 1) => "arrived",
        _ => "only half arrived",
    };
    let right = arrived == if arrives { (1, 1) } else { (0, 0) };
    println!(
        "{name}: {result}{}",
        if right { "" } else { ", which is WRONG" }
    );
    Ok(())
}

fn send_button(flags: MOUSE_EVENT_FLAGS) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    pump(Duration::from_millis(30));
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

    /// Installs and removes the click hook, which a tap does, and sends no
    /// input. Run it with `cargo test --release hook_speed -- --ignored --nocapture`.
    #[test]
    #[ignore = "installs a mouse hook for a moment"]
    fn hook_speed() {
        let (mut installs, mut removals) = (Vec::new(), Vec::new());
        for _ in 0..CHANGES {
            let begin = Instant::now();
            let hook = ClickBlock::start().unwrap();
            installs.push(begin.elapsed());
            let begin = Instant::now();
            drop(hook);
            removals.push(begin.elapsed());
        }
        for (name, times) in [("installing", installs), ("removing", removals)] {
            let mut times: Vec<f64> = times.iter().map(|t| t.as_secs_f64() * 1000.0).collect();
            times.sort_by(f64::total_cmp);
            let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
            println!(
                "{name} the click hook: median {:.3} ms, 95% under {:.3} ms, slowest {:.3} ms",
                at(0.5),
                at(0.95),
                at(1.0)
            );
            assert!(at(0.5) < LOOKUP_LIMIT.as_secs_f64() * 1000.0, "{name}");
        }
    }

    /// Runs through every state of the app in a single process and asserts that
    /// Private Working Set and Private Bytes stay well below 25 MB throughout.
    #[test]
    #[ignore = "measures memory across all app states"]
    fn memory_audit() {
        use crate::actions::Actions;
        use crate::config::{Action, Config};
        use crate::gesture::Edge;
        use crate::tray::Tray;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Threading::GetCurrentProcess;

        #[repr(C)]
        #[derive(Default)]
        struct Counters {
            cb: u32,
            page_fault_count: u32,
            peak_ws: usize,
            ws: usize,
            q_peak_paged: usize,
            q_paged: usize,
            q_peak_nonpaged: usize,
            q_nonpaged: usize,
            pagefile: usize,
            peak_pagefile: usize,
            private_usage: usize,
            private_ws: usize,
            shared_commit: u64,
        }
        unsafe extern "system" {
            fn K32GetProcessMemoryInfo(p: HANDLE, c: *mut Counters, cb: u32) -> i32;
        }
        let read = || {
            let mut c = Counters {
                cb: size_of::<Counters>() as u32,
                ..Default::default()
            };
            unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
            let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
            (mb(c.private_ws), mb(c.ws), mb(c.private_usage))
        };
        let check = |label: &str| {
            let (pws, ws, priv_b) = read();
            println!("{label:<44} PrivWS={pws:6.2} MB  WS={ws:6.2} MB  PrivBytes={priv_b:6.2} MB");
            assert!(pws < 25.0, "{label}: PrivWS {pws:.2} MB >= 25 MB");
            assert!(priv_b < 25.0, "{label}: PrivBytes {priv_b:.2} MB >= 25 MB");
        };

        check("0. test start");

        let _tray = Tray::spawn(|_| {});
        let mut actions = Actions::new();
        thread::sleep(Duration::from_millis(250));
        check("1. main app idle (all workers started)");

        let mut cfg = Config::default();
        actions.begin(Edge::Left, 72.0, &cfg);
        actions.add(0.0, 0.0, Instant::now());
        thread::sleep(Duration::from_millis(120));
        check("2. volume bar shown");
        actions.end();

        actions.begin(Edge::Right, 72.0, &cfg);
        actions.add(0.0, 0.0, Instant::now());
        thread::sleep(Duration::from_millis(120));
        check("3. brightness bar shown");
        actions.end();

        actions.begin(Edge::Bottom, 117.0, &cfg);
        actions.add(0.0, 0.0, Instant::now());
        thread::sleep(Duration::from_millis(250));
        check("4. after video seek (WinRT GSMTC)");
        actions.end();

        thread::sleep(Duration::from_millis(1150));
        check("5. idle after all sliders & bar hidden");

        cfg.top.action = Action::Windows;
        for cycle in 1..=3 {
            actions.prepare(&cfg, [Some(Edge::Top), None]);
            thread::sleep(Duration::from_millis(80));
            actions.begin(Edge::Top, 117.0, &cfg);
            let (mut max_pws, mut max_ws, mut max_priv) = (0.0f64, 0.0f64, 0.0f64);
            for step in 0..35 {
                if step % 7 == 0 {
                    actions.add(10.0, 0.0, Instant::now());
                }
                thread::sleep(Duration::from_millis(40));
                let (pws, ws, priv_b) = read();
                max_pws = max_pws.max(pws);
                max_ws = max_ws.max(ws);
                max_priv = max_priv.max(priv_b);
            }
            println!(
                "6.{cycle}. switcher PEAK during deck           PrivWS={max_pws:6.2} MB  WS={max_ws:6.2} MB  PrivBytes={max_priv:6.2} MB"
            );
            assert!(
                max_pws < 25.0,
                "switcher cycle {cycle} PrivWS {max_pws:.2} MB >= 25 MB"
            );
            assert!(
                max_priv < 25.0,
                "switcher cycle {cycle} PrivBytes {max_priv:.2} MB >= 25 MB"
            );
            actions.cancel();
            thread::sleep(Duration::from_millis(500));
            check(&format!("6.{cycle}. after switcher closed"));
        }

        // Verify Brightness LCD works and restores original value.
        let mut b = Brightness::open().unwrap();
        let orig = b.get().unwrap();
        let other = if orig > 0.5 { orig - 0.01 } else { orig + 0.01 };
        let t0 = Instant::now();
        b.set(other).unwrap();
        let set_ms = t0.elapsed().as_secs_f64() * 1000.0;
        b.set(orig).unwrap();
        println!(
            "Brightness (LCD ioctl) set: {set_ms:.2} ms (orig {:.0}%)",
            orig * 100.0
        );
    }
}
