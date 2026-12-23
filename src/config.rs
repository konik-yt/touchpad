//! The settings file, `%APPDATA%\touchpad\config.toml`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{env, fs, io};

use serde::Deserialize;
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value};

use crate::gesture::Edge;
use crate::shortcut::Shortcut;

const DEFAULT_FILE: &str = include_str!("default.toml");

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub brightness_screen: Screen,
    pub apps: Vec<App>,
    /// Old files list the programs with gestures off here. `parse` moves the
    /// names into `apps`, so this is empty afterwards.
    disabled_apps: Vec<String>,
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

/// The settings of an edge that a program changes. `None` follows the normal setup.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EdgeChange {
    pub action: Option<Action>,
    pub sensitivity: Option<f64>,
    pub width_mm: Option<f64>,
    pub reversed: Option<bool>,
    pub forward: Option<Shortcut>,
    pub back: Option<Shortcut>,
}

impl EdgeChange {
    /// These changes, and the ones of `other` where this has none.
    fn or(self, other: Self) -> Self {
        Self {
            action: self.action.or(other.action),
            sensitivity: self.sensitivity.or(other.sensitivity),
            width_mm: self.width_mm.or(other.width_mm),
            reversed: self.reversed.or(other.reversed),
            forward: self.forward.or(other.forward),
            back: self.back.or(other.back),
        }
    }

    fn write(&self, table: &mut dyn TableLike) {
        set_or_remove(table, "action", self.action.map(Action::name));
        set_or_remove(table, "sensitivity", self.sensitivity);
        set_or_remove(table, "width_mm", self.width_mm);
        set_or_remove(table, "reversed", self.reversed);
        set_or_remove(
            table,
            "forward",
            self.forward.as_ref().map(Shortcut::to_string),
        );
        set_or_remove(table, "back", self.back.as_ref().map(Shortcut::to_string));
    }
}

/// A program and what it changes.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// The file name, such as `chrome.exe`.
    pub program: String,
    /// Tells programs with the same file name apart.
    pub product: Option<String>,
    /// What the settings window calls the program. It has no other effect.
    pub name: Option<String>,
    #[serde(default = "default_gestures")]
    pub gestures: bool,
    #[serde(default)]
    pub left: EdgeChange,
    #[serde(default)]
    pub right: EdgeChange,
    #[serde(default)]
    pub bottom: EdgeChange,
    #[serde(default)]
    pub top: EdgeChange,
}

fn default_gestures() -> bool {
    true
}

impl App {
    pub fn new(program: String, product: Option<String>) -> Self {
        Self {
            program,
            product,
            name: None,
            gestures: true,
            left: EdgeChange::default(),
            right: EdgeChange::default(),
            bottom: EdgeChange::default(),
            top: EdgeChange::default(),
        }
    }

    /// Whether the entry names this product. Numbers in the names are ignored.
    pub fn names_product(&self, product: &str) -> bool {
        let product = without_numbers(product);
        let own = self.product.as_deref().map(without_numbers);
        own.is_some_and(|own| own.eq_ignore_ascii_case(&product))
    }

    pub fn edge(&self, edge: Edge) -> &EdgeChange {
        match edge {
            Edge::Left => &self.left,
            Edge::Right => &self.right,
            Edge::Bottom => &self.bottom,
            Edge::Top => &self.top,
        }
    }

    pub fn edge_mut(&mut self, edge: Edge) -> &mut EdgeChange {
        match edge {
            Edge::Left => &mut self.left,
            Edge::Right => &mut self.right,
            Edge::Bottom => &mut self.bottom,
            Edge::Top => &mut self.top,
        }
    }

    /// Puts this program into a table of the file. An edge without changes
    /// leaves no key.
    fn write(&self, table: &mut dyn TableLike) -> Result<(), String> {
        set(table, "program", self.program.as_str());
        if let Some(product) = &self.product {
            set(table, "product", product.as_str());
        }
        set_or_remove(table, "name", self.name.as_deref());
        if !self.gestures || table.contains_key("gestures") {
            set(table, "gestures", self.gestures);
        }
        for (edge, name) in EDGES {
            let change = self.edge(edge);
            if *change == EdgeChange::default() {
                table.remove(name);
                continue;
            }
            let empty = Item::Value(Value::InlineTable(InlineTable::new()));
            let item = table.entry(name).or_insert(empty);
            change.write(item.as_table_like_mut().ok_or("an edge is not a table")?);
        }
        Ok(())
    }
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

    /// These settings with the changes on top.
    fn with(&self, change: &EdgeChange) -> Self {
        Self {
            action: change.action.unwrap_or(self.action),
            sensitivity: change.sensitivity.unwrap_or(self.sensitivity),
            width_mm: change.width_mm.unwrap_or(self.width_mm),
            reversed: change.reversed.unwrap_or(self.reversed),
            forward: change.forward.clone().or_else(|| self.forward.clone()),
            back: change.back.clone().or_else(|| self.back.clone()),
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
            apps: Vec::new(),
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

const EDGES: [(Edge, &str); 4] = [
    (Edge::Left, "left"),
    (Edge::Right, "right"),
    (Edge::Bottom, "bottom"),
    (Edge::Top, "top"),
];

/// The name without the words that are only digits and dots, so that a new
/// year or version still matches. A name of only numbers stays as it is.
pub fn without_numbers(product: &str) -> String {
    let is_number = |word: &str| word.chars().all(|c| c.is_ascii_digit() || c == '.');
    let words: Vec<_> = product
        .split_whitespace()
        .filter(|w| !is_number(w))
        .collect();
    if words.is_empty() {
        product.to_string()
    } else {
        words.join(" ")
    }
}

impl Config {
    fn parse(text: &str) -> Result<Self, String> {
        let mut config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        config.turn_off_listed_apps();
        for (edge, name) in EDGES {
            config.edge(edge).check(name)?;
        }
        for (i, app) in config.apps.iter().enumerate() {
            if app.program.trim().is_empty() {
                return Err(format!("apps {}: program must not be empty", i + 1));
            }
            for (edge, name) in EDGES {
                let settings = config.edge_in(Some(i), edge);
                settings.check(&format!("{}, {name}", app.program))?;
            }
        }
        Ok(config)
    }

    /// Turns each name in `disabled_apps` into programs with gestures off.
    fn turn_off_listed_apps(&mut self) {
        for name in std::mem::take(&mut self.disabled_apps) {
            let mut has_plain = false;
            let named = self
                .apps
                .iter_mut()
                .filter(|a| a.program.eq_ignore_ascii_case(&name));
            for app in named {
                app.gestures = false;
                has_plain |= app.product.is_none();
            }
            if !has_plain {
                let mut app = App::new(name, None);
                app.gestures = false;
                self.apps.push(app);
            }
        }
    }

    pub fn edge(&self, edge: Edge) -> &EdgeSettings {
        match edge {
            Edge::Left => &self.left,
            Edge::Right => &self.right,
            Edge::Bottom => &self.bottom,
            Edge::Top => &self.top,
        }
    }

    fn edge_mut(&mut self, edge: Edge) -> &mut EdgeSettings {
        match edge {
            Edge::Left => &mut self.left,
            Edge::Right => &mut self.right,
            Edge::Bottom => &mut self.bottom,
            Edge::Top => &mut self.top,
        }
    }

    /// The settings of an edge in a program, or in the normal setup.
    pub fn edge_in(&self, app: Option<usize>, edge: Edge) -> EdgeSettings {
        let normal = self.edge(edge);
        match app.and_then(|i| self.apps.get(i)) {
            Some(app) => normal.with(app.edge(edge)),
            None => normal.clone(),
        }
    }

    /// The settings that apply in a program, with an empty list of programs.
    pub fn for_app(&self, app: Option<usize>) -> Config {
        let edge = |edge| self.edge_in(app, edge);
        Config {
            apps: Vec::new(),
            disabled_apps: Vec::new(),
            left: edge(Edge::Left),
            right: edge(Edge::Right),
            bottom: edge(Edge::Bottom),
            top: edge(Edge::Top),
            ..*self
        }
    }

    /// Changes only the settings that `change` has.
    pub fn set_edge(&mut self, app: Option<usize>, edge: Edge, change: EdgeChange) {
        match app {
            None => *self.edge_mut(edge) = self.edge(edge).with(&change),
            Some(i) => {
                if let Some(app) = self.apps.get_mut(i) {
                    let old = std::mem::take(app.edge_mut(edge));
                    *app.edge_mut(edge) = change.or(old);
                }
            }
        }
    }

    /// Whether an entry is for exactly this program. An entry without a product
    /// is not for a program that has one, because it only stands in for it.
    pub fn has_entry(&self, program: &str, product: Option<&str>) -> bool {
        self.apps.iter().any(|app| {
            app.program.eq_ignore_ascii_case(program)
                && match product {
                    Some(product) => app.names_product(product),
                    None => app.product.is_none(),
                }
        })
    }

    /// The program that the settings in `apps` are for. File names ignore case.
    /// An entry with the product wins over one without a product. `product`
    /// runs only if an entry with this file name names a product.
    pub fn find_app(
        &self,
        program: &str,
        product: impl FnOnce() -> Option<String>,
    ) -> Option<usize> {
        let named = |app: &App| app.program.eq_ignore_ascii_case(program);
        let plain = self
            .apps
            .iter()
            .position(|a| named(a) && a.product.is_none());
        let has_product = self.apps.iter().any(|a| named(a) && a.product.is_some());
        let found = has_product.then(product).flatten().and_then(|product| {
            let same = |app: &App| named(app) && app.names_product(&product);
            self.apps.iter().position(same)
        });
        found.or(plain)
    }

    /// Puts these settings into the text of a settings file. Comments stay.
    fn write(&self, text: &str) -> Result<String, String> {
        let mut document: DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
        let root = document.as_table_mut();
        set(root, "brightness_screen", self.brightness_screen.name());
        // The names are in `apps` now.
        if root.contains_key("disabled_apps") {
            set(root, "disabled_apps", Array::new());
        }
        set(root, "level_bar", self.level_bar);
        set(root, "start_with_windows", self.start_with_windows);
        for (edge, name) in EDGES {
            let item = root.entry(name).or_insert(Item::Table(Table::new()));
            let table = item.as_table_like_mut().ok_or("an edge is not a table")?;
            self.edge(edge).write(table);
        }
        self.write_apps(root)?;
        Ok(document.to_string())
    }

    /// Puts the programs into the ones in the file, so their comments stay. A
    /// program that is not in the file goes last, and a table of the file that
    /// is not in `apps` is removed.
    fn write_apps(&self, root: &mut Table) -> Result<(), String> {
        if self.apps.is_empty() && !root.contains_key("apps") {
            return Ok(());
        }
        let list = root
            .entry("apps")
            .or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
        match list {
            Item::ArrayOfTables(tables) => {
                let owners = self.owners(tables.iter().map(|t| Some(t as &dyn TableLike)));
                let mut at = 0;
                tables.retain(|_| {
                    at += 1;
                    owners[at - 1].is_some()
                });
                for (table, &app) in tables.iter_mut().zip(owners.iter().flatten()) {
                    self.apps[app].write(table)?;
                }
                for app in self.apps_without(&owners) {
                    let mut table = Table::new();
                    app.write(&mut table)?;
                    tables.push(table);
                }
            }
            Item::Value(Value::Array(values)) => {
                let tables = values.iter().map(|v| v.as_inline_table());
                let owners = self.owners(tables.map(|t| t.map(|t| t as &dyn TableLike)));
                let mut at = 0;
                values.retain(|_| {
                    at += 1;
                    owners[at - 1].is_some()
                });
                let tables = values.iter_mut().filter_map(Value::as_inline_table_mut);
                for (table, &app) in tables.zip(owners.iter().flatten()) {
                    self.apps[app].write(table)?;
                }
                for app in self.apps_without(&owners) {
                    let mut table = InlineTable::new();
                    app.write(&mut table)?;
                    values.push(table);
                }
            }
            _ => return Err("apps is not a list of programs".into()),
        }
        Ok(())
    }

    /// For each entry of the file, the index of the program that it is for.
    fn owners<'a>(
        &self,
        tables: impl Iterator<Item = Option<&'a dyn TableLike>>,
    ) -> Vec<Option<usize>> {
        let mut free: Vec<usize> = (0..self.apps.len()).collect();
        let mut owner = |table: &dyn TableLike| {
            let text = |key| table.get(key).and_then(Item::as_str);
            let (name, product) = (text("program")?, text("product"));
            let at = free.iter().position(|&i| {
                let app = &self.apps[i];
                app.program.eq_ignore_ascii_case(name) && app.product.as_deref() == product
            })?;
            Some(free.remove(at))
        };
        tables.map(|table| owner(table?)).collect()
    }

    fn apps_without<'a>(&'a self, owners: &'a [Option<usize>]) -> impl Iterator<Item = &'a App> {
        let at = (0..self.apps.len()).filter(|i| !owners.contains(&Some(*i)));
        at.map(|i| &self.apps[i])
    }
}

/// Removes the key if there is no value.
fn set_or_remove(table: &mut dyn TableLike, key: &str, value: Option<impl Into<Value>>) {
    match value {
        Some(value) => set(table, key, value),
        None => {
            table.remove(key);
        }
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
                let change = EdgeChange {
                    action: Some(action),
                    sensitivity: Some(2.5),
                    width_mm: Some(12.0),
                    reversed: Some(true),
                    forward: shortcut("Alt+Left"),
                    back: shortcut("Alt+Right"),
                };
                let mut program = App::new("a \"b\".exe".into(), Some("A \"B\"".into()));
                program.gestures = false;
                program.name = Some("A & \"B\"".into());
                program.left = change.clone();
                program.right = change.clone();
                program.bottom = change.clone();
                program.top = change;
                let config = Config {
                    brightness_screen: screen,
                    apps: vec![program, App::new("game.exe".into(), None)],
                    disabled_apps: Vec::new(),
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

    fn parse(text: &str) -> Config {
        Config::parse(text).unwrap()
    }

    /// Saves after a change, into the text of a file.
    fn saved(text: &str, change: impl FnOnce(&mut Config)) -> String {
        let mut config = parse(text);
        change(&mut config);
        let saved = config.write(text).unwrap();
        assert_eq!(Config::parse(&saved), Ok(config), "{saved}");
        saved
    }

    #[test]
    fn a_program_changes_only_what_it_sets() {
        let text = "[[apps]]\nprogram = \"a.exe\"\nbottom = { action = \"zoom\" }";
        let mut config = parse(text);
        let here = config.for_app(Some(0));
        let zoom = EdgeSettings::new(Action::Zoom);
        assert_eq!(here.bottom, zoom);
        assert!(here.apps.is_empty());
        for edge in [Edge::Left, Edge::Right, Edge::Top] {
            assert_eq!(here.edge(edge), config.edge(edge));
        }
        config.bottom.width_mm = 12.0;
        assert_eq!(config.for_app(Some(0)).bottom.width_mm, 12.0);
        assert_eq!(config.for_app(Some(0)).bottom.action, Action::Zoom);
        assert_eq!(config.for_app(None).bottom, config.bottom);
        assert_eq!(
            config.edge_in(Some(0), Edge::Bottom),
            config.for_app(Some(0)).bottom
        );
    }

    #[test]
    fn a_change_reaches_only_what_it_sets() {
        let mut config = parse("[[apps]]\nprogram = \"a.exe\"\nbottom = { action = \"zoom\" }");
        let width = EdgeChange {
            width_mm: Some(20.0),
            ..Default::default()
        };
        config.set_edge(Some(0), Edge::Bottom, width.clone());
        let change = &config.apps[0].bottom;
        assert_eq!(
            (change.action, change.width_mm),
            (Some(Action::Zoom), Some(20.0))
        );
        assert_eq!(config.bottom.width_mm, 8.0);
        config.set_edge(None, Edge::Bottom, width);
        assert_eq!(config.bottom.width_mm, 20.0);
        assert_eq!(config.bottom.action, Action::VideoSeek);
        // A program that does not exist changes nothing.
        let before = config.clone();
        config.set_edge(Some(5), Edge::Left, EdgeChange::default());
        assert_eq!(config, before);
    }

    #[test]
    fn a_program_is_found_by_file_name_and_product() {
        let find = |config: &Config, program: &str, product: Option<&str>| {
            config.find_app(program, || product.map(String::from))
        };
        let plain = "[[apps]]\nprogram = \"chrome.exe\"\n";
        let helium = "[[apps]]\nprogram = \"CHROME.EXE\"\nproduct = \"Helium\"\n";
        for (config, plain_at, helium_at) in [
            (parse(&format!("{plain}{helium}")), 0, 1),
            (parse(&format!("{helium}{plain}")), 1, 0),
        ] {
            assert_eq!(find(&config, "Chrome.exe", Some("Helium")), Some(helium_at));
            assert_eq!(
                find(&config, "chrome.exe", Some("Google Chrome")),
                Some(plain_at)
            );
            assert_eq!(find(&config, "chrome.exe", None), Some(plain_at));
        }
        let only_helium = parse(helium);
        assert_eq!(
            find(&only_helium, "chrome.exe", Some("Google Chrome")),
            None
        );
        assert_eq!(find(&only_helium, "chrome.exe", None), None);
        assert_eq!(find(&only_helium, "chrome.exe", Some("Helium")), Some(0));

        let plain = parse(plain);
        assert_eq!(
            plain.find_app("chrome.exe", || unreachable!("no entry has a product")),
            Some(0)
        );
        assert_eq!(
            plain.find_app("other.exe", || unreachable!("no entry has that name")),
            None
        );
    }

    #[test]
    fn an_entry_without_a_product_is_not_for_one_program_in_particular() {
        let config = parse(
            "[[apps]]\nprogram = \"chrome.exe\"\n[[apps]]\nprogram = \"a.exe\"\nproduct = \"Helium 2\"",
        );
        // Chrome and Helium both run as chrome.exe, and each can have its own entry.
        assert!(!config.has_entry("chrome.exe", Some("Google Chrome")));
        assert!(config.has_entry("Chrome.exe", None));
        assert!(config.has_entry("A.exe", Some("Helium 3")));
        assert!(!config.has_entry("a.exe", Some("Chrome")));
        assert!(!config.has_entry("a.exe", None));
        assert!(!config.has_entry("other.exe", None));
    }

    #[test]
    fn numbers_in_product_names_are_ignored() {
        assert_eq!(without_numbers("Adobe Photoshop 2026"), "Adobe Photoshop");
        assert_eq!(without_numbers("Foo 1.2.3 Beta"), "Foo Beta");
        assert_eq!(without_numbers("7-Zip"), "7-Zip");
        assert_eq!(without_numbers("2026"), "2026");
        for entry in ["Adobe Photoshop", "Adobe Photoshop 2025"] {
            let config = parse(&format!(
                "[[apps]]\nprogram = \"ps.exe\"\nproduct = \"{entry}\""
            ));
            let found = config.find_app("ps.exe", || Some("Adobe Photoshop 2026".into()));
            assert_eq!(found, Some(0), "{entry}");
        }
    }

    #[test]
    fn programs_that_were_off_stay_off() {
        let text = "disabled_apps = [\"game.exe\", \"chrome.exe\"]\n\
                    [[apps]]\nprogram = \"chrome.exe\"\nproduct = \"Helium\"\n";
        let config = parse(text);
        let apps: Vec<_> = config
            .apps
            .iter()
            .map(|a| (&*a.program, a.product.as_deref()))
            .collect();
        let expected = [
            ("chrome.exe", Some("Helium")),
            ("game.exe", None),
            ("chrome.exe", None),
        ];
        assert_eq!(apps, expected);
        assert!(config.apps.iter().all(|app| !app.gestures));
        assert!(config.disabled_apps.is_empty());
        let off = |program, product: Option<&str>| {
            let found = config.find_app(program, || product.map(String::from));
            found.is_some_and(|i| !config.apps[i].gestures)
        };
        assert!(off("game.exe", None) && off("Chrome.exe", Some("Google Chrome")));

        let saved = config.write(text).unwrap();
        assert!(saved.contains("disabled_apps = []"), "{saved}");
        assert_eq!(Config::parse(&saved), Ok(config));

        // An entry without a product that exists is not added again.
        let text = "disabled_apps = [\"Game.exe\"]\n[[apps]]\nprogram = \"game.exe\"\nright = { action = \"zoom\" }";
        let config = parse(text);
        assert_eq!(config.apps.len(), 1);
        assert!(!config.apps[0].gestures);
        assert_eq!(config.for_app(Some(0)).right.action, Action::Zoom);
    }

    #[test]
    fn a_save_keeps_the_comments_in_programs() {
        // A table with a header.
        let text = "# Photoshop\n[[apps]] # table\nprogram = \"ps.exe\" # file\nbottom = { action = \"zoom\" } # zoom\n";
        let result = saved(text, |c| c.apps[0].bottom.action = Some(Action::Track));
        let kept = "# Photoshop\n[[apps]] # table\nprogram = \"ps.exe\" # file\nbottom = { action = \"track\" } # zoom\n";
        assert!(result.contains(kept), "{result}");

        // An edge with its own header.
        let text = "[[apps]]\nprogram = \"ps.exe\"\n# Zoom\n[apps.bottom] # edge\naction = \"zoom\" # what\n";
        let result = saved(text, |c| {
            c.apps[0].bottom.action = Some(Action::Track);
            c.apps[0].bottom.reversed = Some(true);
        });
        let kept = "# Zoom\n[apps.bottom] # edge\naction = \"track\" # what\n";
        assert!(
            result.contains(kept) && result.contains("reversed = true"),
            "{result}"
        );
        let result = saved(text, |c| c.apps[0].bottom = EdgeChange::default());
        assert!(
            !result.contains("apps.bottom") && !result.contains("zoom"),
            "{result}"
        );

        // Programs in one list.
        let text = "apps = [\n  # Photoshop\n  { program = \"ps.exe\", bottom = { action = \"zoom\" } }, # one\n  # Chrome\n  { program = \"chrome.exe\" }, # two\n]\n";
        let result = saved(text, |c| c.apps[0].bottom.action = Some(Action::Track));
        let kept = "  # Photoshop\n  { program = \"ps.exe\", bottom = { action = \"track\" } }, # one\n  # Chrome\n  { program = \"chrome.exe\" }, # two\n";
        assert!(result.contains(kept), "{result}");
        let result = saved(text, |c| {
            c.apps.remove(0);
        });
        assert!(
            result.contains("# Chrome") && result.contains("# two"),
            "{result}"
        );
        assert!(
            !result.contains("ps.exe") && !result.contains("# Photoshop"),
            "{result}"
        );
        let result = saved(text, |c| c.apps.push(App::new("new.exe".into(), None)));
        assert!(
            result.contains("# two") && result.contains("new.exe"),
            "{result}"
        );
    }

    #[test]
    fn removing_a_program_keeps_the_comments_of_the_next() {
        let text = "# One\n[[apps]]\nprogram = \"a.exe\" # first\n\n# Two\n[[apps]]\nprogram = \"b.exe\" # second\ngestures = false # off\nleft = { action = \"zoom\" } # zoom\n";
        let result = saved(text, |c| {
            c.apps.remove(0);
        });
        let kept = "# Two\n[[apps]]\nprogram = \"b.exe\" # second\ngestures = false # off\nleft = { action = \"zoom\" } # zoom\n";
        assert!(result.contains(kept), "{result}");
        assert!(
            !result.contains("a.exe") && !result.contains("# first"),
            "{result}"
        );

        let result = saved(text, |c| c.apps.clear());
        assert!(!result.contains(".exe"), "{result}");
    }

    #[test]
    fn a_new_program_goes_last_and_an_edge_without_changes_has_no_key() {
        let mut program = App::new("ps.exe".into(), Some("Adobe Photoshop".into()));
        program.gestures = false;
        program.bottom.action = Some(Action::Zoom);
        let result = saved(DEFAULT_FILE, |c| c.apps.push(program));
        let expected = "\n[[apps]]\nprogram = \"ps.exe\"\nproduct = \"Adobe Photoshop\"\ngestures = false\nbottom = { action = \"zoom\" }\n";
        assert!(result.ends_with(expected), "{result}");

        // A program that follows everything leaves only its name.
        let result = saved(DEFAULT_FILE, |c| {
            c.apps.push(App::new("a.exe".into(), None))
        });
        assert!(
            result.ends_with("\n[[apps]]\nprogram = \"a.exe\"\n"),
            "{result}"
        );

        // Turning gestures back on keeps the key that is there.
        let text = "[[apps]]\nprogram = \"a.exe\"\ngestures = false # off\n";
        let result = saved(text, |c| c.apps[0].gestures = true);
        assert!(result.contains("gestures = true # off"), "{result}");
    }

    #[test]
    fn saving_the_defaults_adds_no_programs() {
        let text = DEFAULT_FILE.replace("\r\n", "\n");
        assert_eq!(Config::default().write(&text).unwrap(), text);
        for text in ["", "left = { action = \"zoom\" }"] {
            let saved = Config::default().write(text).unwrap();
            assert!(!saved.contains("apps"), "{saved}");
        }
    }

    #[test]
    fn wrong_programs_are_rejected() {
        let left = "left = { action = \"shortcuts\" }";
        for (text, words) in [
            ("[[apps]]\nprogram = \"\"", &["program"][..]),
            ("[[apps]]\nleft = { action = \"zoom\" }", &["program"]),
            ("[[apps]]\nprogram = \"a.exe\"\ncolour = 1", &["colour"]),
            (
                "[[apps]]\nprogram = \"a.exe\"\nleft = { colour = 1 }",
                &["colour"],
            ),
            (
                "[[apps]]\nprogram = \"a.exe\"\ntop = { width_mm = 2.0 }",
                &["a.exe", "top", "width_mm"],
            ),
            (
                "[[apps]]\nprogram = \"a.exe\"\nleft = { sensitivity = 0 }",
                &["a.exe", "left", "sensitivity"],
            ),
            (
                &format!("[[apps]]\nprogram = \"a.exe\"\n{left}"),
                &["a.exe", "left", "shortcuts"],
            ),
            (
                "[[apps]]\nprogram = \"a.exe\"\nleft = { action = \"shortcuts\", forward = \"Ctrl+Tab\" }",
                &["a.exe", "left", "shortcuts"],
            ),
        ] {
            let message = Config::parse(text).unwrap_err();
            for word in words {
                assert!(message.contains(word), "{text}: {message}");
            }
        }
    }

    #[test]
    fn a_program_that_uses_shortcuts_may_use_the_normal_keys() {
        let normal =
            "[left]\naction = \"volume\"\nforward = \"Ctrl+Tab\"\nback = \"Ctrl+Shift+Tab\"\n";
        let text =
            format!("{normal}[[apps]]\nprogram = \"a.exe\"\nleft = {{ action = \"shortcuts\" }}");
        let config = parse(&text);
        assert_eq!(config.for_app(Some(0)).left.forward, config.left.forward);
        let own = "[[apps]]\nprogram = \"a.exe\"\nleft = { action = \"shortcuts\", forward = \"Alt+Right\", back = \"Alt+Left\" }";
        assert!(Config::parse(own).is_ok());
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
