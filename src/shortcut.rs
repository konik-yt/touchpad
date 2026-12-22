//! Keyboard shortcuts written as text, such as `Ctrl+Shift+Right`.

use serde::Deserialize;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Shortcut {
    /// Modifiers first, then the key itself.
    pub keys: Vec<VIRTUAL_KEY>,
}

impl TryFrom<String> for Shortcut {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let mut parts: Vec<_> = text.split('+').map(str::trim).collect();
        let key = parts.pop().unwrap_or_default();
        let mut keys = parts
            .into_iter()
            .map(|name| {
                modifier(name).ok_or_else(|| {
                    format!("\"{name}\" in \"{text}\" is not Ctrl, Shift, Alt or Win")
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        keys.push(named_key(key).ok_or_else(|| format!("\"{key}\" in \"{text}\" is not a key"))?);
        Ok(Self { keys })
    }
}

fn modifier(name: &str) -> Option<VIRTUAL_KEY> {
    Some(match name.to_ascii_lowercase().as_str() {
        "ctrl" => VK_CONTROL,
        "shift" => VK_SHIFT,
        "alt" => VK_MENU,
        "win" => VK_LWIN,
        _ => return None,
    })
}

fn named_key(name: &str) -> Option<VIRTUAL_KEY> {
    let name = name.to_ascii_uppercase();
    if let [c @ (b'A'..=b'Z' | b'0'..=b'9')] = name.as_bytes() {
        // Letters and digits use their ASCII code as the key code.
        return Some(VIRTUAL_KEY((*c).into()));
    }
    if let Some(number) = name.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
        return (1..=24)
            .contains(&number)
            .then(|| VIRTUAL_KEY(VK_F1.0 + number - 1));
    }
    Some(match name.as_str() {
        "LEFT" => VK_LEFT,
        "RIGHT" => VK_RIGHT,
        "UP" => VK_UP,
        "DOWN" => VK_DOWN,
        "HOME" => VK_HOME,
        "END" => VK_END,
        "PAGEUP" => VK_PRIOR,
        "PAGEDOWN" => VK_NEXT,
        "INSERT" => VK_INSERT,
        "DELETE" => VK_DELETE,
        "TAB" => VK_TAB,
        "ENTER" => VK_RETURN,
        "SPACE" => VK_SPACE,
        "ESC" => VK_ESCAPE,
        "BACKSPACE" => VK_BACK,
        "PLUS" => VK_OEM_PLUS,
        "MINUS" => VK_OEM_MINUS,
        "COMMA" => VK_OEM_COMMA,
        "PERIOD" => VK_OEM_PERIOD,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Result<Vec<VIRTUAL_KEY>, String> {
        Shortcut::try_from(text.to_string()).map(|s| s.keys)
    }

    #[test]
    fn reads_modifiers_and_keys() {
        assert_eq!(
            keys("Ctrl + shift+Right"),
            Ok(vec![VK_CONTROL, VK_SHIFT, VK_RIGHT])
        );
        assert_eq!(keys("f"), Ok(vec![VK_F]));
        assert_eq!(keys("F12"), Ok(vec![VK_F12]));
    }

    #[test]
    fn rejects_unknown_names() {
        for text in ["", "Ctrl+", "Ctrl+Banana", "A+B", "F25"] {
            assert!(keys(text).is_err(), "{text}");
        }
    }
}
