//! Arrow key presses for video seek.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_LEFT, VK_RIGHT,
};

/// How far the finger moves for each key press.
const MM_PER_PRESS: f64 = 8.0;

/// Turns movement into whole key presses and carries the remainder over.
#[derive(Default)]
pub struct Seek {
    remainder: f64,
}

impl Seek {
    pub fn begin(&mut self) {
        self.remainder = 0.0;
    }

    pub fn add(&mut self, mm: f64) {
        let presses = self.presses(mm);
        let key = if presses > 0 { VK_RIGHT } else { VK_LEFT };
        for _ in 0..presses.abs() {
            press(key);
        }
    }

    /// Positive numbers mean forward.
    fn presses(&mut self, mm: f64) -> i32 {
        self.remainder += mm;
        let presses = (self.remainder / MM_PER_PRESS).trunc();
        self.remainder -= presses * MM_PER_PRESS;
        presses as i32
    }
}

fn press(key: VIRTUAL_KEY) {
    let event = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: KEYEVENTF_EXTENDEDKEY | flags,
                ..Default::default()
            },
        },
    };
    let events = [event(KEYBD_EVENT_FLAGS(0)), event(KEYEVENTF_KEYUP)];
    unsafe { SendInput(&events, size_of::<INPUT>() as i32) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_movements_add_up_to_a_press() {
        let mut seek = Seek::default();
        assert_eq!(seek.presses(5.0), 0);
        assert_eq!(seek.presses(5.0), 1);
        assert_eq!(seek.presses(-18.0), -2);
    }
}
