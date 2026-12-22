//! The settings file, `%APPDATA%\touchpad\config.toml`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{env, fs, io};

use serde::Deserialize;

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Screen {
    Laptop,
    External,
    Both,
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

    fn check(&self, name: &str) -> Result<(), String> {
        if !(0.1..=10.0).contains(&self.sensitivity) {
            return Err(format!("{name}: sensitivity must be from 0.1 to 10"));
        }
        if !(1.0..=30.0).contains(&self.width_mm) {
            return Err(format!("{name}: width_mm must be from 1 to 30"));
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
        }
    }
}

impl Config {
    fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        config.left.check("left")?;
        config.right.check("right")?;
        config.bottom.check("bottom")?;
        Ok(config)
    }

    pub fn edge(&self, edge: Edge) -> &EdgeSettings {
        match edge {
            Edge::Left => &self.left,
            Edge::Right => &self.right,
            Edge::Bottom => &self.bottom,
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
            "[left]\naction = \"shortcuts\"\nforward = \"Ctrl+Tab\"",
        ] {
            assert!(Config::parse(text).is_err(), "{text}");
        }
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

        // Opening it again keeps the user's file.
        ConfigFile::at(path.clone()).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("both"));
        fs::remove_dir_all(&folder).unwrap();
    }
}
