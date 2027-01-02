//! Reads how the user wants Windows to look.

use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::BOOL;

/// Whether Windows is set to show animations.
pub fn wants_animation() -> bool {
    let mut on = BOOL::from(true);
    let value = (&raw mut on).cast();
    let flags = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(value), flags) };
    on.as_bool()
}
