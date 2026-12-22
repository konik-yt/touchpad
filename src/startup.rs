//! Starts the app when the user signs in.

use std::env;
use std::ffi::c_void;
use std::io;

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, w};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("touchpad");

/// Writes the current path each time, because the user can move the `.exe`.
/// A user who turned the app off in Task Manager keeps that choice, because
/// Windows stores it elsewhere.
pub fn set(enabled: bool) -> io::Result<()> {
    let status = if enabled {
        let command = HSTRING::from(format!("\"{}\"", env::current_exe()?.display()));
        // The size includes the final zero.
        let bytes = (command.len() + 1) * size_of::<u16>();
        let data = Some(command.as_ptr().cast::<c_void>());
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, data, bytes as u32) }
    } else {
        match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) } {
            ERROR_FILE_NOT_FOUND => return Ok(()),
            status => status,
        }
    };
    Ok(status.ok()?)
}
