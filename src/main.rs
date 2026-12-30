// No console window opens when the app starts from Explorer.
#![windows_subsystem = "windows"]

mod actions;
mod app;
mod bar;
mod bench;
mod brightness;
mod canvas;
mod config;
mod cursor;
mod display;
mod external;
mod fonts;
mod foreground;
mod gesture;
mod keys;
mod level;
mod live_switcher;
mod logo;
mod matrix;
mod media;
mod record;
mod settings;
mod shortcut;
mod splash;
mod startup;
mod switcher;
mod tap;
mod theme;
mod touchpad;
mod tray;
mod typing;
mod update;
mod volume;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
use windows::core::{HSTRING, Owned, w};

fn main() {
    unsafe {
        // Messages still appear when the app starts from a terminal.
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    if std::env::args().nth(1).as_deref() == Some("bench") {
        if let Err(e) = bench::run() {
            eprintln!("The bench stopped: {e}");
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some(live_switcher::ARGUMENT) {
        live_switcher::run(&std::env::args().skip(2).collect::<Vec<_>>());
        return;
    }
    if std::env::args().nth(1).as_deref() == Some(switcher::ARGUMENT) {
        switcher::run_demo(&std::env::args().skip(2).collect::<Vec<_>>());
        return;
    }
    if std::env::args().nth(1).as_deref() == Some(settings::ARGUMENT) {
        if let Err(e) = settings::run(None) {
            tell(&format!("The settings window could not open: {e}"));
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some(splash::ARGUMENT) {
        open(&std::env::args().skip(2).collect::<Vec<_>>());
        return;
    }
    let Some(running) = claim() else {
        match std::env::args().nth(1).as_deref() {
            Some(record::ARGUMENT) => tell(
                "touchpad is already running. To make a recording, choose Quit in the menu of \
                 its icon in the taskbar corner first.",
            ),
            Some(startup::ARGUMENT) => {}
            // The user looks for the app, so its window opens.
            _ => open(&[]),
        }
        return;
    };
    if std::env::args().nth(1).as_deref() == Some(record::ARGUMENT) {
        if let Err(e) = record::run(std::env::args().nth(2), std::env::args().nth(3)) {
            tell(&format!("The recording stopped: {e}"));
        }
        return;
    }
    let signed_in = std::env::args().nth(1).as_deref() == Some(startup::ARGUMENT);
    match app::run(!signed_in) {
        Ok(app::End::Quit) => {}
        Ok(app::End::Restart) => {
            // The new copy refuses to start while this one holds the name.
            drop(running);
            if let Err(e) = update::restart() {
                tell(&format!("The new version could not start: {e}"));
            }
        }
        Err(e) => tell(&e.message()),
    }
}

/// Plays the start animation and shows the settings window until it closes.
fn open(options: &[String]) {
    if let Err(e) = splash::run(options) {
        tell(&format!("The settings window could not open: {e}"));
    }
}

/// Two copies would apply every slide twice, so the first one holds a name.
/// Returns `None` if another copy has it.
fn claim() -> Option<Owned<HANDLE>> {
    unsafe {
        let name = CreateMutexW(None, false, w!("Local\\touchpad-edge-gestures"));
        let taken = GetLastError() == ERROR_ALREADY_EXISTS;
        let name = Owned::new(name.ok()?);
        (!taken).then_some(name)
    }
}

fn tell(text: &str) {
    eprintln!("{text}");
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("touchpad"),
            MB_OK | MB_ICONINFORMATION,
        )
    };
}
