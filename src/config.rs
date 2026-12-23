//! The settings file, `%APPDATA%\touchpad\config.toml`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{env, fs, io};

use serde::Deserialize;
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

use crate::gesture::Edge;
use crate::shortcut::Shortcut;

const DEFAULT_FILE: &str = include_str!("default.toml");

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub brightness_screen: Screen,
    pub disabled_apps: Vec<String>,
    pub level_bar: bool,
    pub start_with_windows: bool,
    pub left: EdgeSettings,
    pub right: EdgeSettings,
    pub bottom: EdgeSettings,
    pub top: EdgeSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Screen {
    Laptop,
    External,
    Both,
}

impl Screen {
    fn name(self) -> &'static str {
        match self {
            Screen::Laptop => "laptop",
            Screen::External => "external",
            Screen::Both => "both",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Volume,
    Brightness,
    VideoSeek,
    Track,
    Scroll,
    Zoom,
    Shortcuts,
    Off,
}

impl Action {
    pub const ALL: [Action; 8] = [
        Action::Volume,
        Action::Brightness,
        Action::VideoSeek,
        Action::Track,
        Action::Scroll,
        Action::Zoom,
        Action::Shortcuts,
        Action::Off,
    ];

    fn name(self) -> &'static str {
        match self {
            Action::Volume => "volume",
            Action::Brightness => "brightness",
            Action::VideoSeek => "video-seek",
            Action::Track => "track",
            Action::Scroll => "scroll",
            Action::Zoom => "zoom",
            Action::Shortcuts => "shortcuts",
            Action::Off => "off",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EdgeSettings {
    pub action: Action,
    #[serde(default = "default_sensitivity")]
    pub sensitivity: f64,
    #[serde(default = "default_width")]
    pub width_mm: f64,
    #[serde(default)]
    pub reversed: bool,
    pub forward: Option<Shortcut>,
    pub back: Option<Shortcut>,
}

fn default_sensitivity() -> f64 {
    1.0
}

fn default_width() -> f64 {
    8.0
}

impl EdgeSettings {
    fn new(action: Action) -> Self {
        Self {
            action,
            sensitivity: default_sensitivity(),
            width_mm: default_width(),
            reversed: false,
            forward: None,
            back: None,
        }
    }

    fn write(&self, table: &mut dyn TableLike) {
        set(table, "action", self.action.name());
        set(table, "sensitivity", self.sensitivity);
        set(table, "width_mm", self.width_mm);
        set(table, "reversed", self.reversed);
        for (key, shortcut) in [("forward", &self.forward), ("back", &self.back)] {
            if let Some(shortcut) = shortcut {
                set(table, key, shortcut.to_string());
            }
        }
    }

    pub fn check(&self, name: &str) -> Result<(), String> {
        if !(0.1..=10.0).contains(&self.sensitivity) {
            return Err(format!("{name}: sensitivity must be from 0.1 to 10"));
        }
        if !(3.0..=30.0).contains(&self.width_mm) {
            return Err(format!("{name}: width_mm must be from 3 to 30"));
        }
        if self.action == Action::Shortcuts && (self.forward.is_none() || self.back.is_none()) {
            return Err(format!("{name}: shortcuts needs both forward and back"));
        }
        Ok(())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            brightness_screen: Screen::Laptop,
            disabled_apps: Vec::new(),
            level_bar: true,
            start_with_windows: true,
            left: EdgeSettings::new(Action::Volume),
            right: EdgeSettings::new(Action::Brightness),
            bottom: EdgeSettings::new(Action::VideoSeek),
            top: EdgeSettings::new(Action::Off),
        }
    }
}

impl Config {
    fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        config.left.check("left")?;
        config.right.check("right")?;
        config.bottom.check("bottom")?;
        config.top.check("top")?;
        Ok(config)
    }

    pub fn edge(&self, edge: Edge) -> &EdgeSettings {
        match edge {
            Edge::Left => &self.left,
            Edge::Right => &self.right,
            Edge::Bottom => &self.bottom,
            Edge::Top => &self.top,
        }
    }

    pub fn edge_mut(&mut self, edge: Edge) -> &mut EdgeSettings {
        match edge {
            Edge::Left => &mut self.left,
            Edge::Right => &mut self.right,
            Edge::Bottom => &mut self.bottom,
            Edge::Top => &mut self.top,
        }
    }

    /// Puts these settings into the text of a settings file. Comments stay.
    fn write(&self, text: &str) -> Result<String, String> {
        let mut document: DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
        let root = document.as_table_mut();
        set(root, "brightness_screen", self.brightness_screen.name());
        set(
            root,
            "disabled_apps",
            self.disabled_apps.iter().collect::<Value>(),
        );
        set(root, "level_bar", self.level_bar);
        set(root, "start_with_windows", self.start_with_windows);
        for (name, edge) in [
            ("left", &self.left),
            ("right", &self.right),
            ("bottom", &self.bottom),
            ("top", &self.top),
        ] {
            let item = root.entry(name).or_insert(Item::Table(Table::new()));
            edge.write(item.as_table_like_mut().ok_or("an edge is not a table")?);
        }
        Ok(document.to_string())
    }
}

/// Changes a value and keeps the comments around it.
fn set(table: &mut dyn TableLike, key: &str, value: impl Into<Value>) {
    let mut value = value.into();
    match table.get_mut(key) {
        Some(item) => {
            if let Some(old) = item.as_value() {
                *value.decor_mut() = old.decor().clone();
            }
            *item = Item::Value(value);
        }
        None => {
            table.insert(key, Item::Value(value));
        }
    }
}

/// The settings file and the time it was last read.
pub struct ConfigFile {
    path: PathBuf,
    modified: Option<SystemTime>,
}

impl ConfigFile {
    /// Finds the settings file, and creates it if it is missing.
    pub fn open() -> io::Result<Self> {
        let folder = env::var_os("APPDATA").ok_or(io::ErrorKind::NotFound)?;
        Self::at(Path::new(&folder).join("touchpad").join("config.toml"))
    }

    fn at(path: PathBuf) -> io::Result<Self> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        match fs::File::create_new(&path) {
            Ok(mut file) => io::Write::write_all(&mut file, DEFAULT_FILE.as_bytes())?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        Ok(Self {
            path,
            modified: None,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the settings if the file changed since the last call.
    pub fn read_if_changed(&mut self) -> Option<Result<Config, String>> {
        let modified = fs::metadata(&self.path).and_then(|m| m.modified()).ok()?;
        if self.modified == Some(modified) {
            return None;
        }
        // An editor may still hold the file. The next touch tries again.
        let text = fs::read_to_string(&self.path).ok()?;
        self.modified = Some(modified);
        Some(Config::parse(&text))
    }

    pub fn save(&mut self, config: &Config) -> io::Result<()> {
        let text = config
            .write(&fs::read_to_string(&self.path)?)
            .map_err(io::Error::other)?;
        self.replace(&text)
    }

    /// Starts over with the default settings. The old file stays next to the
    /// new one as `config.old.toml`.
    pub fn reset(&mut self) -> io::Result<()> {
        fs::copy(&self.path, self.path.with_extension("old.toml"))?;
        self.replace(DEFAULT_FILE)
    }

    /// Replaces the file in one step, so nobody reads a half-written one.
    fn replace(&mut self, text: &str) -> io::Result<()> {
        let new = self.path.with_extension("new.toml");
        fs::write(&new, text)?;
        fs::rename(&new, &self.path)?;
        self.modified = fs::metadata(&self.path)?.modified().ok();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_file_matches_the_defaults() {
        assert_eq!(Config::parse(DEFAULT_FILE), Ok(Config::default()));
    }

    #[test]
    fn missing_settings_use_the_defaults() {
        let config = Config::parse("[left]\naction = \"zoom\"").unwrap();
        assert_eq!(config.left, EdgeSettings::new(Action::Zoom));
        assert_eq!(config.right, Config::default().right);
    }

    #[test]
    fn wrong_settings_are_rejected() {
        for text in [
            "colour = 1",
            "[left]\naction = \"dance\"",
            "[left]\naction = \"volume\"\nsensitivity = 0",
            "[left]\naction = \"volume\"\nwidth_mm = nan",
            "[left]\naction = \"volume\"\nwidth_mm = 2.0",
            "[left]\naction = \"shortcuts\"\nforward = \"Ctrl+Tab\"",
            "[top]\naction = \"volume\"\nwidth_mm = 31.0",
        ] {
            assert!(Config::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn every_setting_survives_a_save() {
        let shortcut = |text: &str| Shortcut::try_from(text.to_string()).ok();
        for action in Action::ALL {
            for screen in [Screen::Laptop, Screen::External, Screen::Both] {
                let edge = EdgeSettings {
                    action,
                    sensitivity: 2.5,
                    width_mm: 12.0,
                    reversed: true,
                    forward: shortcut("Ctrl+Tab"),
                    back: shortcut("Ctrl+Shift+Tab"),
                };
                let config = Config {
                    brightness_screen: screen,
                    disabled_apps: vec!["game.exe".into(), "a \"b\".exe".into()],
                    level_bar: false,
                    start_with_windows: false,
                    left: edge.clone(),
                    right: edge.clone(),
                    bottom: edge.clone(),
                    top: edge,
                };
                for text in [DEFAULT_FILE, "", "left = { action = \"zoom\" }"] {
                    assert_eq!(
                        Config::parse(&config.write(text).unwrap()),
                        Ok(config.clone())
                    );
                }
            }
        }
    }

    #[test]
    fn a_file_from_0_1_0_keeps_the_top_edge_off() {
        let old = "[left]\naction = \"scroll\"\n[right]\naction = \"zoom\"\n[bottom]\naction = \"track\"\n";
        let config = Config::parse(old).unwrap();
        assert_eq!(config.top, EdgeSettings::new(Action::Off));
        let saved = config.write(old).unwrap();
        assert!(saved.contains("[top]"), "{saved}");
        assert_eq!(Config::parse(&saved), Ok(config));
    }

    #[test]
    fn a_save_keeps_the_rest_of_the_file() {
        let text = DEFAULT_FILE.replace("\r\n", "\n");
        assert_eq!(Config::default().write(&text).unwrap(), text);

        let mut config = Config::default();
        config.left.width_mm = 9.0;
        let text = "# Mine\n[left] # Edge\naction = \"volume\"\n# Wide\nwidth_mm = 8.0 # mm\n";
        let saved = config.write(text).unwrap();
        assert!(saved.contains("# Wide\nwidth_mm = 9.0 # mm\n"), "{saved}");
        assert!(saved.contains("[left] # Edge"), "{saved}");
    }

    #[test]
    fn a_saved_file_is_read_once() {
        let folder = env::temp_dir().join(format!("touchpad-test-{}", std::process::id()));
        let path = folder.join("config.toml");
        let mut file = ConfigFile::at(path.clone()).unwrap();
        assert_eq!(file.read_if_changed(), Some(Ok(Config::default())));
        assert_eq!(file.read_if_changed(), None);

        fs::write(&path, "brightness_screen = \"both\"").unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        let saved = fs::File::options().write(true).open(&path).unwrap();
        saved.set_modified(later).unwrap();
        let config = file.read_if_changed().unwrap().unwrap();
        assert_eq!(config.brightness_screen, Screen::Both);

        // Its own save is not reported as a change, but others see it.
        let mut other = ConfigFile::at(path.clone()).unwrap();
        file.save(&Config::default()).unwrap();
        assert_eq!(file.read_if_changed(), None);
        assert_eq!(other.read_if_changed(), Some(Ok(Config::default())));
        file.save(&config).unwrap();

        // Opening it again keeps the user's file.
        ConfigFile::at(path.clone()).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("both"));
        fs::remove_dir_all(&folder).unwrap();
    }
}
