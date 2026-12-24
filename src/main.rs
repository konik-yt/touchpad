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
mod media;
mod record;
mod settings;
mod shortcut;
mod startup;
mod switcher;
mod tap;
mod theme;
mod touchpad;
mod tray;
mod typing;
mod volume;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
use windows::core::{HSTRING, w};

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
    if std::env::args().nth(1).as_deref() == Some(switcher::ARGUMENT) {
        switcher::run_demo(&std::env::args().skip(2).collect::<Vec<_>>());
        return;
    }
    if std::env::args().nth(1).as_deref() == Some(settings::ARGUMENT) {
        if let Err(e) = settings::run() {
            tell(&format!("The settings window could not open: {e}"));
        }
        return;
    }
    if is_already_running() {
        tell(
            "touchpad is already running. Look for its icon in the taskbar corner. \
             To make a recording, choose Quit there first.",
        );
        return;
    }
    if std::env::args().nth(1).as_deref() == Some(record::ARGUMENT) {
        if let Err(e) = record::run(std::env::args().nth(2), std::env::args().nth(3)) {
            tell(&format!("The recording stopped: {e}"));
        }
        return;
    }
    if let Err(e) = app::run() {
        tell(&e.message());
    }
}

/// Two copies would apply every slide twice. Windows releases the name when
/// the process exits.
fn is_already_running() -> bool {
    unsafe {
        CreateMutexW(None, false, w!("Local\\touchpad-edge-gestures")).is_ok()
            && GetLastError() == ERROR_ALREADY_EXISTS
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
