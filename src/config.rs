//! The settings file, `%APPDATA%\touchpad\config.toml`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{env, fmt, fs, io};

use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value};

use crate::gesture::{Edge, Spot};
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
    /// Old files chose between two window switchers here. Nothing reads it now.
    live_switcher: bool,
    double_tap_corners: bool,
    pub corner_widths: [u8; 4],
    pub hold_tenths: [u8; 4],
    pub double_enabled: [bool; 4],
    pub start_with_windows: bool,
    pub check_for_updates: bool,
    pub left: EdgeSettings,
    pub right: EdgeSettings,
    pub bottom: EdgeSettings,
    pub top: EdgeSettings,
    taps: TapSettings,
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
    Windows,
    Off,
}

impl Action {
    pub const ALL: [Action; 9] = [
        Action::Volume,
        Action::Brightness,
        Action::VideoSeek,
        Action::Track,
        Action::Scroll,
        Action::Zoom,
        Action::Shortcuts,
        Action::Windows,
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
            Action::Windows => "windows",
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

/// What a tap does instead of a click. Any text that is not one of the other
/// values is a shortcut.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum TapAction {
    Mute,
    PlayPause,
    SeekForward(u32),
    SeekBackward(u32),
    Next,
    Previous,
    Shortcut(Shortcut),
    #[default]
    Off,
}

impl TapAction {
    fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        for (prefix, seek) in [
            ("seek-forward-", Self::SeekForward as fn(u32) -> Self),
            ("seek-backward-", Self::SeekBackward),
        ] {
            if let Some(value) = text.strip_prefix(prefix) {
                return value
                    .parse::<u32>()
                    .ok()
                    .filter(|seconds| (1..=60).contains(seconds))
                    .map(seek)
                    .ok_or_else(|| format!("{prefix} requires 1 to 60 seconds"));
            }
        }
        let named = [
            ("mute", Self::Mute),
            ("play-pause", Self::PlayPause),
            ("next", Self::Next),
            ("previous", Self::Previous),
            ("off", Self::Off),
        ];
        if let Some((_, action)) = named
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(text))
        {
            return Ok(action);
        }
        Shortcut::try_from(text.to_string())
            .map(Self::Shortcut)
            .map_err(|e| {
                if text.contains('+') {
                    e
                } else {
                    format!(
                        "\"{text}\" is not mute, play-pause, seek-forward-10, seek-backward-10, next, previous, off \
                         or a shortcut such as Ctrl+W"
                    )
                }
            })
    }
}

impl fmt::Display for TapAction {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Mute => f.write_str("mute"),
            Self::SeekBackward(seconds) => write!(f, "seek-backward-{seconds}"),
            Self::SeekForward(seconds) => write!(f, "seek-forward-{seconds}"),
            Self::PlayPause => f.write_str("play-pause"),
            Self::Next => f.write_str("next"),
            Self::Previous => f.write_str("previous"),
            Self::Shortcut(shortcut) => shortcut.fmt(f),
            Self::Off => f.write_str("off"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Gesture {
    #[default]
    Tap,
    DoubleTap,
    Hold,
}

/// The places that can be tapped, in the order of `TapSettings`.
const TAP_KEYS: [&str; 16] = [
    "left",
    "right",
    "bottom",
    "top",
    "top_left",
    "top_right",
    "bottom_left",
    "bottom_right",
    "top_left_double",
    "top_right_double",
    "bottom_left_double",
    "bottom_right_double",
    "top_left_hold",
    "top_right_hold",
    "bottom_left_hold",
    "bottom_right_hold",
];

fn binding_index(spot: Spot, gesture: Gesture) -> usize {
    spot_index(spot)
        + if matches!(spot, Spot::Corner(_)) {
            gesture as usize * 4
        } else {
            0
        }
}

/// The position in `TAP_KEYS`, which has the edges and corners in their own order.
fn spot_index(spot: Spot) -> usize {
    match spot {
        Spot::Edge(edge) => edge as usize,
        Spot::Corner(corner) => 4 + corner as usize,
    }
}

/// The places that a table of the file sets, with their position in `TAP_KEYS`.
fn read_taps<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<(usize, TapAction)>, D::Error> {
    let table = BTreeMap::<String, String>::deserialize(deserializer)?;
    let read = |(key, text): (String, String)| {
        let at = TAP_KEYS
            .iter()
            .position(|&name| name == key)
            .ok_or_else(|| {
                let names = TAP_KEYS.join(", ");
                D::Error::custom(format!("taps: {key} is not one of {names}"))
            })?;
        let action = TapAction::parse(&text)
            .map_err(|e| D::Error::custom(format!("taps: {key} is wrong. {e}")))?;
        if at < 4
            && matches!(
                action,
                TapAction::SeekForward(_) | TapAction::SeekBackward(_)
            )
        {
            return Err(D::Error::custom(format!(
                "taps: {key} cannot seek. Use a corner gesture."
            )));
        }
        Ok((at, action))
    };
    table.into_iter().map(read).collect()
}

/// What a tap does at each place. A place that the file leaves out is off.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TapSettings([TapAction; 16]);

impl<'de> Deserialize<'de> for TapSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut taps = Self::default();
        for (at, action) in read_taps(deserializer)? {
            taps.0[at] = action;
        }
        Ok(taps)
    }
}

impl TapSettings {
    fn is_off(&self) -> bool {
        self.0.iter().all(|action| *action == TapAction::Off)
    }

    /// Puts the taps into a table of the file. An off that the file does not
    /// list stays unlisted.
    fn write(&self, table: &mut dyn TableLike) {
        for (&name, action) in TAP_KEYS.iter().zip(&self.0) {
            if *action != TapAction::Off || table.contains_key(name) {
                set(table, name, action.to_string());
            }
        }
    }
}

/// The taps that a program changes. `None` follows the normal setup.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TapChanges([Option<TapAction>; 16]);

impl<'de> Deserialize<'de> for TapChanges {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut taps = Self::default();
        for (at, action) in read_taps(deserializer)? {
            taps.0[at] = Some(action);
        }
        Ok(taps)
    }
}

impl TapChanges {
    fn write(&self, table: &mut dyn TableLike) {
        for (&name, change) in TAP_KEYS.iter().zip(&self.0) {
            set_or_remove(table, name, change.as_ref().map(TapAction::to_string));
        }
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
    #[serde(default)]
    taps: TapChanges,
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
            taps: TapChanges::default(),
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

    /// What a tap does in this program, if it changes that.
    #[cfg(test)]
    pub fn tap(&self, spot: Spot) -> Option<&TapAction> {
        self.taps.0[spot_index(spot)].as_ref()
    }

    /// Puts this program into a table of the file. An edge or the taps without
    /// changes leave no key.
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
        if self.taps == TapChanges::default() {
            table.remove("taps");
        } else {
            let empty = Item::Value(Value::InlineTable(InlineTable::new()));
            let item = table.entry("taps").or_insert(empty);
            self.taps
                .write(item.as_table_like_mut().ok_or("taps is not a table")?);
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
            live_switcher: false,
            double_tap_corners: false,
            corner_widths: [12; 4],
            hold_tenths: [30; 4],
            double_enabled: [true; 4],
            start_with_windows: true,
            check_for_updates: true,
            left: EdgeSettings::new(Action::Volume),
            right: EdgeSettings::new(Action::Brightness),
            bottom: EdgeSettings::new(Action::VideoSeek),
            top: EdgeSettings::new(Action::Off),
            taps: TapSettings::default(),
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
        config.live_switcher = false;
        config.turn_off_listed_apps();
        if config
            .corner_widths
            .iter()
            .any(|width| !(6..=30).contains(width))
        {
            return Err("corner_widths must be 6 to 30 mm".into());
        }
        if config
            .hold_tenths
            .iter()
            .any(|time| !(5..=50).contains(time))
        {
            return Err("hold_tenths must be 5 to 50".into());
        }
        if config.double_tap_corners {
            for i in 4..8 {
                let old = std::mem::take(&mut config.taps.0[i]);
                if config.taps.0[i + 4] == TapAction::Off {
                    config.taps.0[i + 4] = old;
                }
                for app in &mut config.apps {
                    let old = app.taps.0[i].take();
                    if app.taps.0[i + 4].is_none() {
                        app.taps.0[i + 4] = old;
                    }
                }
            }
            config.double_tap_corners = false;
        }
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
            taps: TapSettings(std::array::from_fn(|i| self.binding_at(app, i))),
            ..*self
        }
    }

    /// What a tap does in the normal setup.
    #[cfg(test)]
    pub fn tap(&self, spot: Spot) -> &TapAction {
        &self.taps.0[spot_index(spot)]
    }

    /// What a tap does in a program, or in the normal setup. A program that
    /// sets a tap to off wins over an action of the normal setup.
    #[cfg(test)]
    pub fn tap_in(&self, app: Option<usize>, spot: Spot) -> TapAction {
        self.binding(app, spot, Gesture::Tap)
    }

    fn binding_at(&self, app: Option<usize>, index: usize) -> TapAction {
        app.and_then(|i| self.apps.get(i)?.taps.0[index].as_ref())
            .unwrap_or(&self.taps.0[index])
            .clone()
    }

    pub fn binding(&self, app: Option<usize>, spot: Spot, gesture: Gesture) -> TapAction {
        self.binding_at(app, binding_index(spot, gesture))
    }

    pub fn action(&self, spot: Spot, gesture: Gesture) -> &TapAction {
        &self.taps.0[binding_index(spot, gesture)]
    }

    pub fn has_override(&self, app: Option<usize>, spot: Spot, gesture: Gesture) -> bool {
        app.and_then(|i| self.apps.get(i))
            .is_some_and(|app| app.taps.0[binding_index(spot, gesture)].is_some())
    }

    pub fn enabled(&self, spot: Spot, gesture: Gesture) -> bool {
        if let Spot::Corner(corner) = spot
            && gesture == Gesture::DoubleTap
            && !self.double_enabled[corner as usize]
        {
            return false;
        }
        *self.action(spot, gesture) != TapAction::Off
    }

    /// `None` removes the change of a program. In the normal setup it means off.
    #[cfg(test)]
    pub fn set_tap(&mut self, app: Option<usize>, spot: Spot, action: Option<TapAction>) {
        self.set_binding(app, spot, Gesture::Tap, action);
    }

    pub fn set_binding(
        &mut self,
        app: Option<usize>,
        spot: Spot,
        gesture: Gesture,
        action: Option<TapAction>,
    ) {
        let index = binding_index(spot, gesture);
        match app {
            None => self.taps.0[index] = action.unwrap_or_default(),
            Some(i) => {
                if let Some(app) = self.apps.get_mut(i) {
                    app.taps.0[index] = action;
                }
            }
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

    /// What the app reads after these settings are written to a new file.
    #[cfg(test)]
    pub fn round_trip(&self) -> Result<Self, String> {
        Self::parse(&self.write(DEFAULT_FILE)?)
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
        root.remove("live_switcher");
        root.remove("double_tap_corners");
        set(
            root,
            "corner_widths",
            self.corner_widths
                .map(i64::from)
                .into_iter()
                .collect::<Array>(),
        );
        set(
            root,
            "hold_tenths",
            self.hold_tenths
                .map(i64::from)
                .into_iter()
                .collect::<Array>(),
        );
        set(
            root,
            "double_enabled",
            self.double_enabled.into_iter().collect::<Array>(),
        );
        set(root, "start_with_windows", self.start_with_windows);
        set(root, "check_for_updates", self.check_for_updates);
        for (edge, name) in EDGES {
            let item = root.entry(name).or_insert(Item::Table(Table::new()));
            let table = item.as_table_like_mut().ok_or("an edge is not a table")?;
            self.edge(edge).write(table);
        }
        self.write_taps(root)?;
        self.write_apps(root)?;
        Ok(document.to_string())
    }

    /// Adds `[taps]` only when a tap has an action or the file has it already.
    fn write_taps(&self, root: &mut Table) -> Result<(), String> {
        if self.taps.is_off() && !root.contains_key("taps") {
            return Ok(());
        }
        let item = root.entry("taps").or_insert(Item::Table(Table::new()));
        self.taps
            .write(item.as_table_like_mut().ok_or("taps is not a table")?);
        Ok(())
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

    pub fn at(path: PathBuf) -> io::Result<Self> {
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
    use crate::gesture::Corner;

    const SPOTS: [(Spot, &str); 8] = [
        (Spot::Edge(Edge::Left), "left"),
        (Spot::Edge(Edge::Right), "right"),
        (Spot::Edge(Edge::Bottom), "bottom"),
        (Spot::Edge(Edge::Top), "top"),
        (Spot::Corner(Corner::TopLeft), "top_left"),
        (Spot::Corner(Corner::TopRight), "top_right"),
        (Spot::Corner(Corner::BottomLeft), "bottom_left"),
        (Spot::Corner(Corner::BottomRight), "bottom_right"),
    ];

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
                let mut config = Config {
                    brightness_screen: screen,
                    apps: vec![program, App::new("game.exe".into(), None)],
                    disabled_apps: Vec::new(),
                    level_bar: false,
                    live_switcher: false,
                    double_tap_corners: false,
                    corner_widths: [6, 12, 18, 30],
                    hold_tenths: [5, 15, 30, 50],
                    double_enabled: [true, false, true, false],
                    start_with_windows: false,
                    check_for_updates: false,
                    left: edge.clone(),
                    right: edge.clone(),
                    bottom: edge.clone(),
                    top: edge,
                    taps: TapSettings::default(),
                };
                let taps = [
                    TapAction::Mute,
                    TapAction::PlayPause,
                    TapAction::Next,
                    TapAction::Previous,
                    shortcut_action("Ctrl+W"),
                    TapAction::Off,
                ];
                for (i, (spot, _)) in SPOTS.into_iter().enumerate() {
                    config.set_tap(None, spot, Some(taps[i % taps.len()].clone()));
                    // One tap of the program follows the normal setup.
                    let own = (i != 2).then(|| taps[(i + 1) % taps.len()].clone());
                    config.set_tap(Some(0), spot, own);
                }
                for text in [DEFAULT_FILE, "", "left = { action = \"zoom\" }"] {
                    assert_eq!(
                        Config::parse(&config.write(text).unwrap()),
                        Ok(config.clone())
                    );
                }
            }
        }
    }

    fn shortcut_action(text: &str) -> TapAction {
        TapAction::Shortcut(Shortcut::try_from(text.to_string()).unwrap())
    }

    #[test]
    fn the_example_of_the_design_loads() {
        let config = parse(
            "[taps]\nleft = \"mute\"\ntop_right = \"play-pause\"\n\
             bottom = \"Ctrl+W\"            # Anything else is a shortcut\n\
             [[apps]]\nprogram = \"Photoshop.exe\"\nproduct = \"Adobe Photoshop\"\n\
             gestures = true\nbottom = { action = \"zoom\" }\ntaps = { top_right = \"off\" }\n",
        );
        for (spot, name) in SPOTS {
            let expected = match name {
                "left" => TapAction::Mute,
                "top_right" => TapAction::PlayPause,
                "bottom" => shortcut_action("Ctrl+W"),
                _ => TapAction::Off,
            };
            assert_eq!(config.tap(spot), &expected, "{name}");
        }
        let app = &config.apps[0];
        assert_eq!(
            app.tap(Spot::Corner(Corner::TopRight)),
            Some(&TapAction::Off)
        );
        assert_eq!(app.tap(Spot::Edge(Edge::Left)), None);
    }

    #[test]
    fn seek_forward_round_trips_only_valid_intervals() {
        for seconds in [1, 5, 10, 60] {
            let action = TapAction::SeekForward(seconds);
            assert_eq!(TapAction::parse(&action.to_string()).unwrap(), action);
        }
        for text in ["seek-forward-0", "seek-forward-61", "seek-forward-1.5"] {
            assert!(TapAction::parse(text).is_err());
        }
    }

    #[test]
    fn every_value_of_a_tap_is_read_and_written() {
        for (text, action) in [
            ("mute", TapAction::Mute),
            ("play-pause", TapAction::PlayPause),
            ("next", TapAction::Next),
            ("previous", TapAction::Previous),
            ("off", TapAction::Off),
            ("Ctrl+Shift+W", shortcut_action("Ctrl+Shift+W")),
            ("F5", shortcut_action("F5")),
        ] {
            let config = parse(&format!("[taps]\nleft = \"{text}\""));
            assert_eq!(config.tap(Spot::Edge(Edge::Left)), &action, "{text}");
            assert_eq!(action.to_string(), text);
        }
    }

    #[test]
    fn a_program_changes_only_the_taps_it_sets() {
        let text = "[taps]\nleft = \"mute\"\ntop_right = \"play-pause\"\nbottom = \"next\"\n\
                    [[apps]]\nprogram = \"a.exe\"\ntaps = { top_right = \"off\", bottom = \"Ctrl+W\" }";
        let mut config = parse(text);
        let top_right = Spot::Corner(Corner::TopRight);
        let (left, bottom) = (Spot::Edge(Edge::Left), Spot::Edge(Edge::Bottom));
        let here = config.for_app(Some(0));
        // An off in a program wins over an action in the normal setup.
        assert_eq!(here.tap(top_right), &TapAction::Off);
        assert_eq!(here.tap(bottom), &shortcut_action("Ctrl+W"));
        assert_eq!(here.tap(left), &TapAction::Mute);
        assert_eq!(config.for_app(None).tap(top_right), &TapAction::PlayPause);
        for (spot, _) in SPOTS {
            assert_eq!(config.tap_in(Some(0), spot), *here.tap(spot));
            assert_eq!(config.tap_in(None, spot), *config.tap(spot));
        }
        // A key that is missing follows the normal setup, also after it changes.
        config.set_tap(None, left, Some(TapAction::Next));
        assert_eq!(config.for_app(Some(0)).tap(left), &TapAction::Next);
        assert_eq!(config.tap_in(Some(0), left), TapAction::Next);
        // An entry that does not exist leaves the normal setup.
        assert_eq!(config.tap_in(Some(9), left), TapAction::Next);
    }

    #[test]
    fn a_tap_is_changed_in_the_normal_setup_or_a_program() {
        let mut config = parse("[taps]\nleft = \"mute\"\n[[apps]]\nprogram = \"a.exe\"");
        let left = Spot::Edge(Edge::Left);
        let corner = Spot::Corner(Corner::BottomLeft);
        config.set_tap(Some(0), left, Some(TapAction::Off));
        config.set_tap(Some(0), corner, Some(TapAction::Previous));
        assert_eq!(config.apps[0].tap(left), Some(&TapAction::Off));
        assert_eq!(config.tap(left), &TapAction::Mute);
        assert_eq!(config.tap_in(Some(0), corner), TapAction::Previous);
        // None takes the change of a program away.
        config.set_tap(Some(0), left, None);
        assert_eq!(config.apps[0].tap(left), None);
        assert_eq!(config.tap_in(Some(0), left), TapAction::Mute);
        // In the normal setup, None means off.
        config.set_tap(None, left, None);
        assert_eq!(config.tap(left), &TapAction::Off);
        config.set_tap(None, left, Some(TapAction::Next));
        assert_eq!(config.tap(left), &TapAction::Next);
        // A program that does not exist changes nothing.
        let before = config.clone();
        config.set_tap(Some(5), left, Some(TapAction::Mute));
        assert_eq!(config, before);
    }

    #[test]
    fn a_file_from_0_1_0_has_every_tap_off() {
        let old = "[left]\naction = \"scroll\"\n[right]\naction = \"zoom\"\n[bottom]\naction = \"track\"\n";
        let config = parse(old);
        for (spot, name) in SPOTS {
            assert_eq!(config.tap(spot), &TapAction::Off, "{name}");
        }
        assert_eq!(config, Config::parse(&config.write(old).unwrap()).unwrap());
        for text in [old, "", DEFAULT_FILE] {
            let saved = config.write(text).unwrap();
            assert_eq!(saved.contains("taps"), text == DEFAULT_FILE, "{saved}");
        }
        let with_program = saved(old, |c| c.apps.push(App::new("a.exe".into(), None)));
        assert!(!with_program.contains("taps"), "{with_program}");
    }

    #[test]
    fn edge_seeks_are_rejected_in_defaults_and_program_overrides() {
        for text in [
            "[taps]\nleft = 'seek-forward-10'",
            "[[apps]]\nprogram = 'player.exe'\ntaps = { top = 'seek-backward-5' }",
        ] {
            assert!(
                Config::parse(text)
                    .unwrap_err()
                    .contains("Use a corner gesture")
            );
        }
    }

    #[test]
    fn wrong_taps_are_rejected() {
        for (text, words) in [
            (
                "[taps]\nleft = \"mutte\"",
                &[
                    "left",
                    "mutte",
                    "mute",
                    "play-pause",
                    "next",
                    "previous",
                    "off",
                ][..],
            ),
            (
                "[taps]\ntop_left = \"Ctrl+Banana\"",
                &["top_left", "Banana"],
            ),
            ("[taps]\nmiddle = \"mute\"", &["middle"]),
            ("[taps]\nleft = 5", &["left"]),
            ("taps = \"mute\"", &["taps"]),
            (
                "[[apps]]\nprogram = \"a.exe\"\ntaps = { bottom = \"mutte\" }",
                &["bottom", "mutte", "play-pause"],
            ),
            (
                "[[apps]]\nprogram = \"a.exe\"\ntaps = { middle = \"mute\" }",
                &["middle"],
            ),
            (
                "[[apps]]\nprogram = \"a.exe\"\n[apps.taps]\nright = \"Alt+Nothing\"",
                &["right", "Nothing"],
            ),
        ] {
            let message = Config::parse(text).unwrap_err();
            for word in words {
                assert!(message.contains(word), "{text}: {message}");
            }
        }
    }

    #[test]
    fn a_save_keeps_the_comments_in_taps() {
        let left = Spot::Edge(Edge::Left);

        // The normal setup.
        let text =
            "# Taps\n[taps] # table\n# Left\nleft = \"mute\" # sound\ntop = \"off\" # none\n";
        let result = saved(text, |c| c.set_tap(None, left, Some(TapAction::Next)));
        let kept =
            "# Taps\n[taps] # table\n# Left\nleft = \"next\" # sound\ntop = \"off\" # none\n";
        assert!(result.contains(kept), "{result}");
        let result = saved(text, |c| c.set_tap(None, left, None));
        assert!(
            result.contains("# Left\nleft = \"off\" # sound\n"),
            "{result}"
        );
        let result = saved(text, |c| {
            c.set_tap(None, Spot::Corner(Corner::TopRight), Some(TapAction::Mute));
        });
        assert!(
            result.contains("top_right = \"mute\"")
                && result.contains("# Left\nleft = \"mute\" # sound\n"),
            "{result}"
        );

        // A program with taps in one line.
        let text =
            "[[apps]]\nprogram = \"a.exe\"\ntaps = { left = \"mute\", top = \"off\" } # taps\n";
        let result = saved(text, |c| c.set_tap(Some(0), left, Some(TapAction::Next)));
        let kept = "taps = { left = \"next\", top = \"off\" } # taps\n";
        assert!(result.contains(kept), "{result}");
        let result = saved(text, |c| c.set_tap(Some(0), left, None));
        assert!(
            result.contains("taps = { top = \"off\" } # taps\n"),
            "{result}"
        );

        // A program with a table of its own.
        let text =
            "[[apps]]\nprogram = \"a.exe\"\n# Taps\n[apps.taps] # table\nleft = \"mute\" # sound\n";
        let result = saved(text, |c| {
            c.set_tap(Some(0), left, Some(TapAction::Previous))
        });
        let kept = "# Taps\n[apps.taps] # table\nleft = \"previous\" # sound\n";
        assert!(result.contains(kept), "{result}");
        let result = saved(text, |c| {
            c.set_tap(
                Some(0),
                Spot::Corner(Corner::BottomLeft),
                Some(TapAction::Mute),
            );
        });
        assert!(
            result.contains("bottom_left = \"mute\"") && result.contains("left = \"mute\" # sound"),
            "{result}"
        );
    }

    #[test]
    fn a_program_without_changed_taps_has_no_taps_key() {
        let left = Spot::Edge(Edge::Left);
        for text in [
            "[[apps]]\nprogram = \"a.exe\"\ntaps = { left = \"mute\" } # taps\n",
            "[[apps]]\nprogram = \"a.exe\"\n[apps.taps]\nleft = \"mute\"\n",
        ] {
            let result = saved(text, |c| c.set_tap(Some(0), left, None));
            assert!(!result.contains("taps"), "{result}");
            assert!(result.contains("program = \"a.exe\""), "{result}");
        }
        let result = saved(DEFAULT_FILE, |c| {
            let mut app = App::new("a.exe".into(), None);
            app.bottom.action = Some(Action::Zoom);
            c.apps.push(app);
        });
        // The comments of the file mention taps, so only the programs are read.
        let apps = &result[result.find("\n[[apps]]").unwrap()..];
        assert!(!apps.contains("taps"), "{apps}");
        let result = saved(DEFAULT_FILE, |c| {
            c.apps.push(App::new("a.exe".into(), None));
            c.set_tap(Some(0), left, Some(TapAction::Mute));
        });
        assert!(
            result.ends_with("\n[[apps]]\nprogram = \"a.exe\"\ntaps = { left = \"mute\" }\n"),
            "{result}"
        );
    }

    #[test]
    fn a_save_adds_the_taps_table_only_when_a_tap_has_an_action() {
        let left = Spot::Edge(Edge::Left);
        let result = saved("", |c| c.set_tap(None, left, Some(TapAction::Mute)));
        assert!(result.contains("[taps]\nleft = \"mute\"\n"), "{result}");
        assert!(!result.contains("top_left"), "{result}");
        // The file of the defaults lists every tap, and a save keeps them.
        let text = DEFAULT_FILE.replace("\r\n", "\n");
        for (_, name) in SPOTS {
            assert!(text.contains(&format!("\n{name} = \"off\"\n")), "{name}");
        }
        let result = saved(&text, |c| c.set_tap(None, left, Some(TapAction::Mute)));
        assert!(result.contains("\nleft = \"mute\"\n"), "{result}");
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
    fn legacy_double_enabled_and_app_overrides_migrate() {
        let config = parse(
            "double_tap_corners = true\n[taps]\ntop_left = 'play-pause'\n[[apps]]\nprogram = 'player.exe'\ntaps = { top_left = 'seek-backward-10' }",
        );
        let spot = Spot::Corner(Corner::TopLeft);
        assert_eq!(config.tap(spot), &TapAction::Off);
        assert_eq!(
            config.binding(None, spot, Gesture::DoubleTap),
            TapAction::PlayPause
        );
        assert_eq!(
            config.binding(Some(0), spot, Gesture::DoubleTap),
            TapAction::SeekBackward(10)
        );
        assert_eq!(parse(&config.write("").unwrap()), config);
    }

    #[test]
    fn the_old_choice_of_a_window_switcher_is_ignored_and_dropped() {
        let rest = "level_bar = false\n[top]\naction = 'windows'\nwidth_mm = 9.0\n\
                    [[apps]]\nprogram = 'player.exe'\ngestures = false\n";
        for old in ["true", "false"] {
            let text = format!("# Mine\nlive_switcher = {old}\n{rest}");
            let config = parse(&text);
            assert_eq!(config, parse(rest));
            assert_eq!(config.top.action, Action::Windows);
            assert!(!config.level_bar && !config.apps[0].gestures);
            let saved = config.write(&text).unwrap();
            assert!(!saved.contains("live_switcher"), "{saved}");
            assert_eq!(parse(&saved), config);
        }
        assert!(!DEFAULT_FILE.contains("live_switcher"));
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
