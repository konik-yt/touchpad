//! Sends key presses and wheel movement to the program in front.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// One wheel notch in Windows' units.
pub const NOTCH: i32 = 120;

/// Presses a key while holding the keys before it, then releases them all.
pub fn press(keys: &[VIRTUAL_KEY]) {
    let down = keys.iter().map(|&k| key(k, KEYBD_EVENT_FLAGS(0)));
    let up = keys.iter().rev().map(|&k| key(k, KEYEVENTF_KEYUP));
    send(&down.chain(up).collect::<Vec<_>>());
}

/// Positive amounts scroll up, or right if `horizontal`.
pub fn scroll(amount: i32, horizontal: bool) {
    send(&[wheel(amount, horizontal)]);
}

/// Turns the wheel with Ctrl held, which zooms in most programs.
pub fn zoom(notches: i32) {
    send(&[
        key(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        wheel(notches * NOTCH, false),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ]);
}

fn send(events: &[INPUT]) {
    unsafe { SendInput(events, size_of::<INPUT>() as i32) };
}

fn wheel(amount: i32, horizontal: bool) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                mouseData: amount as u32,
                dwFlags: if horizontal {
                    MOUSEEVENTF_HWHEEL
                } else {
                    MOUSEEVENTF_WHEEL
                },
                ..Default::default()
            },
        },
    }
}

fn key(key: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    // Without this flag Windows treats these as number pad keys.
    let extended = [
        VK_LEFT,
        VK_RIGHT,
        VK_UP,
        VK_DOWN,
        VK_HOME,
        VK_END,
        VK_PRIOR,
        VK_NEXT,
        VK_INSERT,
        VK_DELETE,
        VK_LWIN,
        VK_MEDIA_NEXT_TRACK,
        VK_MEDIA_PREV_TRACK,
        VK_MEDIA_PLAY_PAUSE,
    ]
    .contains(&key);
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: if extended {
                    flags | KEYEVENTF_EXTENDEDKEY
                } else {
                    flags
                },
                ..Default::default()
            },
        },
    }
}
