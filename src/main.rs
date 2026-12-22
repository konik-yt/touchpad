mod app;
mod brightness;
mod cursor;
mod gesture;
mod keys;
mod level;
mod touchpad;
mod volume;

fn main() -> windows::core::Result<()> {
    app::run()
}
