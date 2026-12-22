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
mod foreground;
mod gesture;
mod keys;
mod level;
mod shortcut;
mod startup;
mod touchpad;
mod tray;
mod volume;

fn main() -> windows::core::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("bench") => bench::run(),
        _ => app::run(),
    }
}
