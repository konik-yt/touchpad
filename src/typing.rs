//! Notices that a key was pressed, so taps can ignore the palms of someone who
//! types. It never learns which key: it reads only the header of a key message,
//! which names the device, and never the data after it, which names the key.

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_HEADER, RIDEV_INPUTSINK,
    RIM_TYPEKEYBOARD, RegisterRawInputDevices,
};
use windows::core::Result;

const PAGE_GENERIC: u16 = 0x01;
const KEYBOARD: u16 = 0x06;

/// Where a `WM_INPUT` message comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender {
    /// A key of a real keyboard went down or up, or repeats.
    Keyboard,
    /// A program made up a key press, as this app does for its shortcuts.
    Program,
    /// Not a keyboard, so it can be a touchpad.
    Device,
}

/// Asks Windows to tell `window` about every key, even in the background.
pub fn register(window: HWND) -> Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: PAGE_GENERIC,
        usUsage: KEYBOARD,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: window,
    };
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
}

/// Reads where a message comes from, and nothing else. Whether a key went down
/// or up is stored beside the key itself, so the app does not know that either.
pub fn sender(handle: HRAWINPUT) -> Option<Sender> {
    let mut header = RAWINPUTHEADER::default();
    let mut size = size_of::<RAWINPUTHEADER>() as u32;
    let data = Some((&raw mut header).cast::<c_void>());
    let read = unsafe { GetRawInputData(handle, RID_HEADER, data, &mut size, size) };
    (read == size_of::<RAWINPUTHEADER>() as u32).then(|| sender_of(&header))
}

fn sender_of(header: &RAWINPUTHEADER) -> Sender {
    if header.dwType != RIM_TYPEKEYBOARD.0 {
        Sender::Device
    } else if header.hDevice.is_invalid() {
        // Input from SendInput has no device.
        Sender::Program
    } else {
        Sender::Keyboard
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;
    use windows::Win32::UI::Input::RIM_TYPEHID;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE,
        PeekMessageW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT,
    };
    use windows::core::w;

    use super::*;
    use crate::keys;

    #[test]
    fn only_a_key_with_a_device_is_from_a_keyboard() {
        let device = HANDLE(0x10041 as _);
        for (kind, device, sender) in [
            (RIM_TYPEKEYBOARD, device, Sender::Keyboard),
            (RIM_TYPEKEYBOARD, HANDLE::default(), Sender::Program),
            (RIM_TYPEHID, device, Sender::Device),
        ] {
            let header = RAWINPUTHEADER {
                dwType: kind.0,
                hDevice: device,
                ..Default::default()
            };
            assert_eq!(sender_of(&header), sender);
        }
    }

    /// Presses a key that Windows gives no meaning, the way the app presses
    /// shortcuts. Run it with
    /// `cargo test --release injected_key -- --ignored --nocapture`.
    #[test]
    #[ignore = "sends a key without a meaning to the program in front"]
    fn an_injected_key_is_not_typing() {
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .unwrap();
        register(window).unwrap();
        keys::press(&[VIRTUAL_KEY(0xE8)]);

        let mut senders = Vec::new();
        let mut slowest = Duration::ZERO;
        let mut message = MSG::default();
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_millis(300) {
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                if message.message == WM_INPUT {
                    let read = Instant::now();
                    senders.push(sender(HRAWINPUT(message.lParam.0 as _)));
                    slowest = slowest.max(read.elapsed());
                }
                unsafe { DispatchMessageW(&message) };
            }
            thread::sleep(Duration::from_millis(1));
        }
        unsafe { DestroyWindow(window) }.unwrap();
        println!("{senders:?}, slowest read {slowest:?}");
        // A press and a release. A key that someone types meanwhile fails this.
        assert_eq!(senders, [Some(Sender::Program); 2]);
    }
}
