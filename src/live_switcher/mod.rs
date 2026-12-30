//! View 2 of the window switcher: a row of the open windows that the finger
//! moves through, drawn on the GPU over the blurred desktop. It runs in its own
//! process, which the app starts for a slide and ends soon after.

mod child;
mod draw;
mod host;
mod job;
mod live;
mod motion;
mod route;
mod show;
mod wire;

pub use child::{ARGUMENT, run};
pub use host::Switcher;
#[cfg(test)]
pub use host::program;
