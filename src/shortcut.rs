//! Keyboard shortcuts written as text, such as `Ctrl+Shift+Right`.

use std::fmt;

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

impl Shortcut {
    /// Returns `None` if the key has no name in the settings file.
    pub fn new(modifiers: &[VIRTUAL_KEY], key: VIRTUAL_KEY) -> Option<Self> {
        key_name(key)?;
        let mut keys = modifiers.to_vec();
        keys.push(key);
        Some(Self { keys })
    }
}

/// Writes the text that the settings file uses.
impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let names: Vec<_> = self
            .keys
            .iter()
            .filter_map(|&key| modifier_name(key).map(str::to_string).or(key_name(key)))
            .collect();
        f.write_str(&names.join("+"))
    }
}

const MODIFIERS: [(&str, VIRTUAL_KEY); 4] = [
    ("Ctrl", VK_CONTROL),
    ("Shift", VK_SHIFT),
    ("Alt", VK_MENU),
    ("Win", VK_LWIN),
];

const KEYS: [(&str, VIRTUAL_KEY); 19] = [
    ("Left", VK_LEFT),
    ("Right", VK_RIGHT),
    ("Up", VK_UP),
    ("Down", VK_DOWN),
    ("Home", VK_HOME),
    ("End", VK_END),
    ("PageUp", VK_PRIOR),
    ("PageDown", VK_NEXT),
    ("Insert", VK_INSERT),
    ("Delete", VK_DELETE),
    ("Tab", VK_TAB),
    ("Enter", VK_RETURN),
    ("Space", VK_SPACE),
    ("Esc", VK_ESCAPE),
    ("Backspace", VK_BACK),
    ("Plus", VK_OEM_PLUS),
    ("Minus", VK_OEM_MINUS),
    ("Comma", VK_OEM_COMMA),
    ("Period", VK_OEM_PERIOD),
];

fn find_key(table: &[(&str, VIRTUAL_KEY)], name: &str) -> Option<VIRTUAL_KEY> {
    let entry = table.iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
    entry.map(|&(_, key)| key)
}

fn find_name(table: &[(&'static str, VIRTUAL_KEY)], key: VIRTUAL_KEY) -> Option<&'static str> {
    table
        .iter()
        .find(|&&(_, k)| k == key)
        .map(|&(name, _)| name)
}

fn modifier(name: &str) -> Option<VIRTUAL_KEY> {
    find_key(&MODIFIERS, name)
}

fn modifier_name(key: VIRTUAL_KEY) -> Option<&'static str> {
    find_name(&MODIFIERS, key)
}

fn named_key(name: &str) -> Option<VIRTUAL_KEY> {
    let upper = name.to_ascii_uppercase();
    if let [c @ (b'A'..=b'Z' | b'0'..=b'9')] = upper.as_bytes() {
        // Letters and digits use their ASCII code as the key code.
        return Some(VIRTUAL_KEY((*c).into()));
    }
    if let Some(number) = upper.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
        return (1..=24)
            .contains(&number)
            .then(|| VIRTUAL_KEY(VK_F1.0 + number - 1));
    }
    find_key(&KEYS, name)
}

fn key_name(key: VIRTUAL_KEY) -> Option<String> {
    if let Ok(c @ (b'A'..=b'Z' | b'0'..=b'9')) = u8::try_from(key.0) {
        return Some(char::from(c).to_string());
    }
    if (VK_F1.0..=VK_F24.0).contains(&key.0) {
        return Some(format!("F{}", key.0 - VK_F1.0 + 1));
    }
    find_name(&KEYS, key).map(str::to_string)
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
    fn writes_the_text_it_reads() {
        for text in ["Ctrl+Shift+Right", "F", "Alt+F12", "Win+7", "PageUp"] {
            let shortcut = Shortcut::try_from(text.to_string()).unwrap();
            assert_eq!(shortcut.to_string(), text);
        }
        assert_eq!(Shortcut::new(&[], VK_VOLUME_MUTE), None);
    }

    #[test]
    fn rejects_unknown_names() {
        for text in ["", "Ctrl+", "Ctrl+Banana", "A+B", "F25"] {
            assert!(keys(text).is_err(), "{text}");
        }
    }
}
