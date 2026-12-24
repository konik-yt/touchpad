//! The fonts that are built into the app.

use std::sync::Once;

use windows::core::{PCWSTR, w};

use crate::canvas;

pub const FONT: PCWSTR = w!("Archivo Expanded SemiBold");
pub const BOLD: PCWSTR = w!("Archivo Expanded ExtraBold");

const FILES: [&[u8]; 2] = [
    include_bytes!("../assets/fonts/ArchivoExpanded-SemiBold.ttf"),
    include_bytes!("../assets/fonts/ArchivoExpanded-ExtraBold.ttf"),
];

/// Makes the fonts usable by name. More calls do nothing.
pub fn add() {
    static ADDED: Once = Once::new();
    ADDED.call_once(|| canvas::add_fonts(&FILES));
}
