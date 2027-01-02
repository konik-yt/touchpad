//! The look of the settings window: where each control is and how it is drawn.
//! Sizes are in pixels at 100% scaling.

use std::mem::discriminant;

use windows::core::PCWSTR;

use super::icons::{self, Icon};
use super::pad::{CORNERS, EDGES, Pad, PadColors, Shown, Widths};
use crate::canvas::{Align, Canvas, Point, Rect, Style, rect};
use crate::config::{
    Action, App, Config, EdgeChange, EdgeSettings, Gesture, Screen, TapAction, without_numbers,
};
use crate::fonts::{BOLD, FONT};
use crate::gesture::{Contact, Corner, Edge, Spot};
use crate::shortcut::Shortcut;

pub const WIDTH: f32 = 720.0;
pub const HEIGHT: f32 = 600.0;
/// Transparent space around the window for its shadow.
pub const MARGIN: f32 = 24.0;
const CORNER: f32 = 20.0;

/// How wide and high a label is. The line about taps makes an edge's higher.
const LABEL: Point = (150.0, 44.0);
const TAP_LINE: f32 = 16.0;

const SLIDER: Rect = rect(440.0, 460.0, 256.0, 30.0);
const KNOB: f32 = 18.0;

/// The row of programs, between the title and the buttons.
const ROW: Rect = rect(142.0, 11.0, 480.0, 30.0);
const ALL_WIDTH: f32 = 40.0;
const PROGRAM_WIDTH: f32 = 30.0;
const MORE_WIDTH: f32 = 46.0;
const GAP: f32 = 4.0;
/// The selected program shows its name after the icon, in a button this wide
/// at most. It needs the width of the name and this much more.
const NAME_BUTTON: f32 = 180.0;
const NAME_EXTRA: f32 = 46.0;
/// Where the name starts in the button of the selected program.
const NAME_X: f32 = 31.0;
const SLIDE_PAGE: Rect = rect(24.0, 388.0, 80.0, 30.0);
const TAP_PAGE: Rect = rect(110.0, 388.0, 80.0, 30.0);

const STATUS: Rect = rect(206.0, 394.0, 172.0, 20.0);
const UNDO: Rect = rect(382.0, 390.0, 54.0, 28.0);
const GESTURES: Rect = rect(440.0, 390.0, 256.0, 28.0);
/// The settings that get faint when gestures are off in the selected program.
const SETTINGS: Rect = rect(12.0, 424.0, 696.0, 168.0);
/// The actions are in rows of this many.
const COLUMNS: usize = 3;
/// Every place that can be selected, clockwise from the left edge.
const SPOTS: [Spot; 8] = [
    Spot::Edge(Edge::Left),
    Spot::Corner(Corner::TopLeft),
    Spot::Edge(Edge::Top),
    Spot::Corner(Corner::TopRight),
    Spot::Edge(Edge::Right),
    Spot::Corner(Corner::BottomRight),
    Spot::Edge(Edge::Bottom),
    Spot::Corner(Corner::BottomLeft),
];

/// Which of the two settings of a place the lower part of the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Slide,
    Tap,
}

/// A choice on the Tap page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tile {
    Mute,
    PlayPause,
    SeekForward,
    SeekBackward,
    Next,
    Previous,
    Shortcut,
    Off,
}

impl Tile {
    const ALL: [Tile; 6] = [
        Tile::Mute,
        Tile::PlayPause,
        Tile::Next,
        Tile::Previous,
        Tile::Shortcut,
        Tile::Off,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Id {
    /// A program in the row, or `None` for the normal setup.
    App(Option<usize>),
    /// The menu of the programs that left the row.
    More,
    /// The menu to add a program.
    Add,
    Undo,
    /// The switch for the gestures in the selected program.
    Gestures,
    /// An edge or a corner of the pad.
    Spot(Spot),
    Page(Page),
    Action(Action),
    Tap(Tile),
    /// The field with the keys that a tap presses.
    TapKeys,
    DoubleTapCorners,
    Gesture(Gesture),
    CornerWidth,
    HoldTime,
    Width,
    /// Whether the direction is reversed.
    Direction(bool),
    Forward,
    Back,
    Screen(Screen),
    LevelBar,
    Startup,
    Updates,
    General,
    Close,
}

pub struct View {
    pub config: Config,
    /// The program that the settings are for, or `None` for the normal setup.
    pub app: Option<usize>,
    pub spot: Spot,
    pub gesture: Gesture,
    /// The page that an edge shows. A corner only has the Tap page.
    edge_page: Page,
    /// Whether the settings for all edges replace the ones for one edge.
    pub general: bool,
    pub hover: Option<Id>,
    pub focus: Id,
    /// The focus outline appears once the keyboard is used.
    pub show_focus: bool,
    /// The shortcut field that waits for a key press.
    pub capturing: Option<Id>,
    pub problem: Option<String>,
    pub light: bool,
    pad: Pad,
    /// One for each program in `config`.
    entries: Vec<Entry>,
    drag: Option<Drag>,
    /// The window and the pad without any controls.
    empty: Option<Canvas>,
    /// Everything except the dots, lights and labels.
    still: Option<Canvas>,
    /// The last picture. The next one reuses its memory, because Windows is slow
    /// to hand out a new bitmap of this size for every frame.
    frame: Option<Canvas>,
}

/// A program in the row, with what it takes to draw it.
struct Entry {
    program: String,
    product: Option<String>,
    name: String,
    /// How wide the name is on one line.
    name_width: f32,
    /// How wide the button is when the program is selected.
    button: f32,
    icon: Option<Canvas>,
    /// Whether the icon was looked for.
    loaded: bool,
}

/// A drag of the slider and the settings from before it.
struct Drag {
    corner: Option<Corner>,
    hold: Option<Corner>,
    seek: Option<Spot>,
    app: Option<usize>,
    edge: Edge,
    before: Config,
}

/// Where the buttons of the row are.
struct Row {
    /// The programs in the row, after the one for all of them.
    shown: Vec<(Option<usize>, Rect)>,
    /// The button for the programs that left the row, and how many left.
    more: Option<(Rect, usize)>,
    add: Rect,
}

struct Colors {
    window: u32,
    text: u32,
    dim: u32,
    control: u32,
    hover: u32,
    /// Text on a chosen button, which has the text colour.
    on_text: u32,
    /// The light, dark enough to read as text.
    touched: u32,
    problem: u32,
    pad: PadColors,
}

const LIGHT: Colors = Colors {
    window: 0xFF_E4_E7_EA,
    text: 0xFF_1A_1D_20,
    dim: 0xFF_55_5C_63,
    control: 0xFF_D3_D8_DC,
    hover: 0xFF_C5_CB_D0,
    on_text: 0xFF_FF_FF_FF,
    touched: 0xFF_00_7A_3D,
    problem: 0xFF_A8_1C_1C,
    pad: PadColors {
        top_far: 0xFF_EE_F0_F2,
        top_near: 0xFF_FF_FF_FF,
        side: 0xFF_B4_BB_C2,
        rim: 0xFF_FF_FF_FF,
        groove: 0xFF_CD_D3_D8,
        dot: 0xFF_A8_AF_B6,
        line: 0xFF_46_4E_56,
        light: 0xFF_00_B0_5A,
        shadow: 0.3,
    },
};

const DARK: Colors = Colors {
    window: 0xFF_25_28_2C,
    text: 0xFF_F3_F5_F6,
    dim: 0xFF_A8_AF_B6,
    control: 0xFF_33_37_3C,
    hover: 0xFF_40_45_4B,
    on_text: 0xFF_1C_1F_22,
    touched: 0xFF_3D_DF_88,
    problem: 0xFF_FF_9B_94,
    pad: PadColors {
        top_far: 0xFF_2F_33_38,
        top_near: 0xFF_3D_42_48,
        side: 0xFF_19_1B_1E,
        rim: 0x38_FF_FF_FF,
        groove: 0xFF_1B_1E_21,
        dot: 0xFF_70_78_80,
        line: 0xFF_EC_F0_F3,
        light: 0xFF_34_E0_80,
        shadow: 0.55,
    },
};

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

impl View {
    /// `pad` is the size of the touchpad in millimetres.
    pub fn new(config: Config, pad: (f64, f64), light: bool) -> Self {
        let mut pad = Pad::new(pad, &widths(&config, None));
        pad.set_corner_widths(config.corner_widths);
        let mut view = Self {
            config,
            app: None,
            spot: Spot::Edge(Edge::Left),
            gesture: Gesture::Tap,
            edge_page: Page::Slide,
            general: false,
            hover: None,
            focus: Id::App(None),
            show_focus: false,
            capturing: None,
            problem: None,
            light,
            pad,
            entries: Vec::new(),
            drag: None,
            empty: None,
            still: None,
            frame: None,
        };
        view.refresh();
        view
    }

    /// How many window-sized bitmaps are in memory.
    #[cfg(test)]
    pub fn kept(&self) -> usize {
        [&self.empty, &self.still, &self.frame]
            .into_iter()
            .flatten()
            .count()
    }

    /// Call this after a change to anything except the touches.
    pub fn changed(&mut self) {
        self.still = None;
    }

    /// Call this after a change of the size or the theme, and to free the memory
    /// while the window is in the background.
    pub fn restyled(&mut self) {
        (self.empty, self.still, self.frame) = (None, None, None);
    }

    /// Frees what only makes the next frame faster. The backdrop stays, because
    /// it is slow to draw.
    pub fn trim(&mut self) {
        (self.still, self.frame) = (None, None);
    }

    /// Returns whether the picture changes. A touchpad keeps reporting a finger
    /// that rests.
    pub fn touch(&mut self, pad: (f64, f64), contacts: &[Contact]) -> bool {
        let resized = !self.pad.is_size(pad.0, pad.1);
        if resized {
            self.pad = Pad::new(pad, &self.widths());
            self.pad.set_corner_widths(self.config.corner_widths);
            self.restyled();
        }
        self.pad.touch(contacts) || resized
    }

    /// Returns whether anything still moves.
    pub fn step(&mut self, seconds: f32, animate: bool) -> bool {
        self.pad.set_corner_widths(self.config.corner_widths);
        self.pad.step(&self.widths(), seconds, animate)
    }

    /// Whether the pad may have to move after a change of the settings.
    pub fn needs_frames(&self) -> bool {
        self.pad.is_touched() || self.pad.is_resizing(&self.widths())
    }

    /// The edge that the Slide page is about. A corner has no Slide page.
    fn selected_edge(&self) -> Edge {
        match self.spot {
            Spot::Edge(edge) => edge,
            Spot::Corner(_) => Edge::Left,
        }
    }

    pub fn page(&self) -> Page {
        match self.spot {
            Spot::Edge(_) => self.edge_page,
            Spot::Corner(_) => Page::Tap,
        }
    }

    /// Selects an edge or a corner of the pad.
    pub fn select_spot(&mut self, spot: Spot) {
        self.spot = spot;
        self.gesture = Gesture::Tap;
        self.general = false;
        self.capturing = None;
    }

    pub fn open_page(&mut self, page: Page) {
        self.edge_page = page;
        self.general = false;
        self.capturing = None;
    }

    /// The settings of the selected edge, with the changes of the selected program.
    pub fn edge(&self) -> EdgeSettings {
        self.config.edge_in(self.app, self.selected_edge())
    }

    /// Changes the selected edge of the selected program, or of the normal setup.
    pub fn set(&mut self, change: EdgeChange) {
        if let Spot::Edge(edge) = self.spot {
            self.config.set_edge(self.app, edge, change);
        }
    }

    /// What a tap at the selected spot does in the selected program.
    pub fn tap(&self) -> TapAction {
        self.config.binding(self.app, self.spot, self.gesture)
    }

    pub fn choose_tap(&mut self, tile: Tile) {
        let action = match tile {
            Tile::SeekBackward => match self.tap() {
                action @ TapAction::SeekBackward(_) => action,
                _ => TapAction::SeekBackward(10),
            },
            Tile::SeekForward => match self.tap() {
                action @ TapAction::SeekForward(_) => action,
                _ => TapAction::SeekForward(10),
            },
            Tile::Mute => TapAction::Mute,
            Tile::PlayPause => TapAction::PlayPause,
            Tile::Next => TapAction::Next,
            Tile::Previous => TapAction::Previous,
            Tile::Shortcut => match self.tap() {
                keys @ TapAction::Shortcut(_) => keys,
                // The app needs keys. These are the ones of the normal setup.
                _ => match Shortcut::try_from("Ctrl+Tab".to_string()) {
                    Ok(keys) => TapAction::Shortcut(keys),
                    Err(_) => return,
                },
            },
            Tile::Off => TapAction::Off,
        };
        self.config
            .set_binding(self.app, self.spot, self.gesture, Some(action));
    }

    /// Gives a recorded shortcut to the field that waited for it.
    pub fn record(&mut self, field: Id, shortcut: Shortcut) {
        let mut change = EdgeChange::default();
        match field {
            Id::Forward => change.forward = Some(shortcut),
            Id::Back => change.back = Some(shortcut),
            Id::TapKeys => {
                let action = TapAction::Shortcut(shortcut);
                return self
                    .config
                    .set_binding(self.app, self.spot, self.gesture, Some(action));
            }
            _ => return,
        }
        self.set(change);
    }

    fn widths(&self) -> Widths {
        widths(&self.config, self.app)
    }

    /// Which corners have an action, in the order of `CORNERS`.
    fn corner_taps(&self) -> [bool; 4] {
        CORNERS.map(|corner| self.label_action(Spot::Corner(corner)).1 != TapAction::Off)
    }

    /// What a program changes in an edge, or `None` if it changes nothing.
    fn change_in(&self, edge: Edge) -> Option<&EdgeChange> {
        let app = self.config.apps.get(self.app?)?;
        Some(app.edge(edge)).filter(|change| **change != EdgeChange::default())
    }

    /// Whether the selected program changes what a tap at this spot does.
    fn label_action(&self, spot: Spot) -> (Gesture, TapAction) {
        for gesture in [Gesture::Tap, Gesture::DoubleTap, Gesture::Hold] {
            if gesture == Gesture::DoubleTap && !self.double_enabled(spot) {
                continue;
            }
            let action = self.config.binding(self.app, spot, gesture);
            if action != TapAction::Off {
                return (gesture, action);
            }
        }
        (Gesture::Tap, TapAction::Off)
    }

    fn double_enabled(&self, spot: Spot) -> bool {
        matches!(spot, Spot::Corner(c) if self.config.double_enabled[c as usize])
    }

    pub fn change_corner(&mut self, step: Option<bool>) {
        let Spot::Corner(corner) = self.spot else {
            return;
        };
        let i = corner as usize;
        if let Some(up) = step {
            let width = &mut self.config.corner_widths[i];
            *width = if up {
                (*width + 1).min(30)
            } else {
                (*width - 1).max(6)
            };
            self.pad.set_corner_widths(self.config.corner_widths);
        } else {
            self.config.double_enabled[i] ^= true;
        }
    }

    fn changes_tap(&self, spot: Spot) -> bool {
        [Gesture::Tap, Gesture::DoubleTap, Gesture::Hold]
            .into_iter()
            .any(|gesture| self.config.has_override(self.app, spot, gesture))
    }

    /// Whether the selected program changes what the open page shows.
    fn is_changed(&self) -> bool {
        match self.page() {
            Page::Slide => self.change_in(self.selected_edge()).is_some(),
            Page::Tap => self.config.has_override(self.app, self.spot, self.gesture),
        }
    }

    /// Removes the changes of the selected program in the open page.
    pub fn undo(&mut self) {
        match (self.page(), self.spot) {
            (Page::Slide, Spot::Edge(edge)) => {
                let app = self.app.and_then(|i| self.config.apps.get_mut(i));
                if let Some(app) = app {
                    *app.edge_mut(edge) = EdgeChange::default();
                }
            }
            _ if self.app.is_some() => {
                self.config
                    .set_binding(self.app, self.spot, self.gesture, None)
            }
            _ => {}
        }
    }

    /// Selects a program, or the normal setup for `None`.
    pub fn select(&mut self, app: Option<usize>) {
        self.app = app.filter(|&i| i < self.config.apps.len());
        self.general = false;
        self.capturing = None;
        if matches!(self.focus, Id::App(_)) {
            self.focus = Id::App(self.app);
        }
    }

    pub fn add_app(&mut self, app: App) {
        self.config.apps.push(app);
        self.refresh();
        self.select(Some(self.config.apps.len() - 1));
    }

    /// Removes the selected program and selects the normal setup.
    pub fn remove_app(&mut self) -> Option<App> {
        let i = self.app.filter(|&i| i < self.config.apps.len())?;
        let app = self.config.apps.remove(i);
        self.refresh();
        self.select(None);
        Some(app)
    }

    /// Takes new settings, from an edit of the file. The selected program stays
    /// selected if it is still there.
    pub fn replace(&mut self, config: Config) {
        let was = self.app.and_then(|i| self.config.apps.get(i));
        let was = was.map(|app| (app.program.clone(), app.product.clone()));
        self.config = config;
        self.pad.set_corner_widths(self.config.corner_widths);
        self.app = was.and_then(|(program, product)| {
            let same = |app: &App| {
                let similar = product.as_deref().is_some_and(|p| app.names_product(p));
                app.program.eq_ignore_ascii_case(&program) && (app.product == product || similar)
            };
            self.config.apps.iter().position(same)
        });
        if self.app.is_none() {
            self.capturing = None;
        }
        self.refresh();
        if matches!(self.focus, Id::App(_)) {
            self.focus = Id::App(self.app);
        }
    }

    /// Looks up the names of the programs again. Programs that stay keep their icons.
    fn refresh(&mut self) {
        let measure = Canvas::new(1, 1);
        let name_style = Style {
            font: BOLD,
            size: 11.5,
            align: Align::Left,
        };
        let mut old = std::mem::take(&mut self.entries);
        for app in &self.config.apps {
            let name = display_name(app);
            let same =
                |e: &Entry| e.program == app.program && e.product == app.product && e.name == name;
            let entry = match old.iter().position(same) {
                Some(i) => old.swap_remove(i),
                None => {
                    let name_width = measure.text_width(&name, name_style);
                    Entry {
                        program: app.program.clone(),
                        product: app.product.clone(),
                        // One pixel more, so that rounding does not shorten the text.
                        button: (name_width + 1.0 + NAME_EXTRA).ceil().min(NAME_BUTTON),
                        name,
                        name_width,
                        icon: None,
                        loaded: false,
                    }
                }
            };
            self.entries.push(entry);
        }
    }

    /// Gives each program without an icon the one that `load` finds.
    pub fn load_icons(&mut self, mut load: impl FnMut(&App) -> Option<Canvas>) {
        for (entry, app) in self.entries.iter_mut().zip(&self.config.apps) {
            if !entry.loaded {
                entry.icon = load(app);
                entry.loaded = true;
            }
        }
    }

    /// The name and the icon of a program, with the size in pixels of the icon.
    pub fn menu_entry(&self, app: usize, size: i32) -> Option<(String, Canvas)> {
        let entry = self.entries.get(app)?;
        Some((
            entry.name.clone(),
            small_icon(entry.icon.as_ref(), &entry.name, size),
        ))
    }

    /// The programs in the row and the ones that left it. Programs leave from
    /// the end, but never the selected one.
    fn layout(&self) -> (Vec<usize>, Vec<usize>) {
        let selected = self.app.filter(|&i| i < self.entries.len());
        let width = |i: usize| {
            if Some(i) == selected {
                self.entries[i].button
            } else {
                PROGRAM_WIDTH
            }
        };
        let mut shown: Vec<usize> = (0..self.entries.len()).collect();
        let mut left = Vec::new();
        loop {
            let more = if left.is_empty() { 0.0 } else { MORE_WIDTH };
            let buttons = shown.iter().map(|&i| width(i)).sum::<f32>();
            let count = 2 + shown.len() + usize::from(!left.is_empty());
            let total = ALL_WIDTH + buttons + more + PROGRAM_WIDTH + GAP * (count - 1) as f32;
            let leaving = shown.iter().rposition(|&i| Some(i) != selected);
            match leaving {
                Some(at) if total > ROW.w => left.insert(0, shown.remove(at)),
                _ => return (shown, left),
            }
        }
    }

    /// The name of the selected program.
    pub fn selected_name(&self) -> Option<String> {
        Some(self.entries.get(self.app?)?.name.clone())
    }

    /// The programs that left the row.
    pub fn left_out(&self) -> Vec<usize> {
        self.layout().1
    }

    fn row(&self) -> Row {
        let (shown, left) = self.layout();
        let mut x = ROW.x;
        let mut next = |w: f32| {
            let place = rect(x, ROW.y, w, ROW.h);
            x += w + GAP;
            place
        };
        let mut places = vec![(None, next(ALL_WIDTH))];
        for i in shown {
            let wide = self.app == Some(i);
            places.push((
                Some(i),
                next(if wide {
                    self.entries[i].button
                } else {
                    PROGRAM_WIDTH
                }),
            ));
        }
        let more = (!left.is_empty()).then(|| (next(MORE_WIDTH), left.len()));
        Row {
            shown: places,
            more,
            add: next(PROGRAM_WIDTH),
        }
    }

    /// The name of a program in a box under the row, for a program that is
    /// pointed at or has the focus, if its button does not show the whole name.
    fn tooltip(&self) -> Option<(Rect, &str)> {
        let Some(Id::App(Some(i))) = self.hover.or(self.show_focus.then_some(self.focus)) else {
            return None;
        };
        let entry = self.entries.get(i)?;
        let whole = entry.button >= entry.name_width + NAME_EXTRA;
        if self.app == Some(i) && whole {
            return None;
        }
        let place = self.place(Id::App(Some(i)))?;
        let w = (entry.name_width + 20.0).ceil().min(WIDTH - 40.0);
        let x = place.x.min(WIDTH - 20.0 - w);
        Some((rect(x, ROW.y + ROW.h + 4.0, w, 24.0), &entry.name))
    }

    /// Starts a drag of the slider for the selected edge.
    pub fn begin_drag(&mut self, x: f32) {
        self.drag = Some(Drag {
            hold: match (self.focus, self.spot) {
                (Id::HoldTime, Spot::Corner(corner)) => Some(corner),
                _ => None,
            },
            corner: match (self.focus, self.spot) {
                (Id::CornerWidth, Spot::Corner(corner)) => Some(corner),
                _ => None,
            },
            seek: self.seek_seconds().map(|_| self.spot),
            app: self.app,
            edge: self.selected_edge(),
            before: self.config.clone(),
        });
        self.drag_to(x);
    }

    /// Returns whether the width changed. The drag stays with the program and
    /// the edge where it began.
    pub fn drag_to(&mut self, x: f32) -> bool {
        let width = self.width_at(x);
        let Some(drag) = &self.drag else {
            return false;
        };
        if let Some(corner) = drag.hold {
            let next = (5.0 + Self::slider_share(x) * 45.0).round() as u8;
            let current = &mut self.config.hold_tenths[corner as usize];
            let changed = *current != next;
            *current = next;
            return changed;
        }
        if let Some(corner) = drag.corner {
            let share = Self::slider_share(x);
            let next = (6.0 + share * 24.0).round() as u8;
            let current = &mut self.config.corner_widths[corner as usize];
            let changed = *current != next;
            *current = next;
            self.pad.set_corner_widths(self.config.corner_widths);
            return changed;
        }
        if let Some(spot) = drag.seek {
            let action = seek_with_seconds(
                self.config.binding(drag.app, spot, self.gesture),
                width as u32,
            );
            let changed = self.config.binding(drag.app, spot, self.gesture) != action;
            self.config
                .set_binding(drag.app, spot, self.gesture, Some(action));
            return changed;
        }
        let (app, edge) = (drag.app, drag.edge);
        let old = self.config.edge_in(app, edge).width_mm;
        let change = EdgeChange {
            width_mm: Some(width),
            ..Default::default()
        };
        self.config.set_edge(app, edge, change);
        old != width
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Ends the drag. Returns `None` if there was none, and whether the width
    /// is another one than it was at the start. If not, the settings are exactly
    /// the ones from before, so that a program keeps following the normal width.
    pub fn end_drag(&mut self) -> Option<bool> {
        let drag = self.drag.take()?;
        let width = |config: &Config| config.edge_in(drag.app, drag.edge).width_mm;
        let moved = if drag.hold.is_some() {
            self.config.hold_tenths != drag.before.hold_tenths
        } else if drag.corner.is_some() {
            self.config.corner_widths != drag.before.corner_widths
        } else if let Some(spot) = drag.seek {
            self.config.binding(drag.app, spot, self.gesture)
                != drag.before.binding(drag.app, spot, self.gesture)
        } else {
            width(&self.config) != width(&drag.before)
        };
        if !moved {
            self.config = drag.before;
        }
        Some(moved)
    }

    fn seek_seconds(&self) -> Option<u32> {
        if self.page() == Page::Tap
            && let TapAction::SeekForward(seconds) | TapAction::SeekBackward(seconds) = self.tap()
        {
            return Some(seconds);
        }
        None
    }

    pub fn step_slider(&mut self, up: bool) -> bool {
        if self.focus == Id::HoldTime
            && let Spot::Corner(corner) = self.spot
        {
            let time = &mut self.config.hold_tenths[corner as usize];
            let next = if up {
                (*time + 1).min(50)
            } else {
                (*time - 1).max(5)
            };
            let changed = *time != next;
            *time = next;
            return changed;
        }
        if self.focus == Id::CornerWidth {
            let previous = self.config.corner_widths;
            self.change_corner(Some(up));
            return previous != self.config.corner_widths;
        }
        if let Some(seconds) = self.seek_seconds() {
            let next = if up {
                (seconds + 1).min(60)
            } else {
                (seconds - 1).max(1)
            };
            if next == seconds {
                return false;
            }
            self.config.set_binding(
                self.app,
                self.spot,
                self.gesture,
                Some(seek_with_seconds(self.tap(), next)),
            );
            return true;
        }
        let next = self.next_width(up);
        if next == self.edge().width_mm {
            return false;
        }
        self.set(EdgeChange {
            width_mm: Some(next),
            ..Default::default()
        });
        true
    }

    pub fn knob(&self, width: f64) -> Point {
        let share = if let Some(seconds) = self.seek_seconds() {
            (seconds - 1) as f32 / 59.0
        } else {
            ((width - 3.0) / 27.0).clamp(0.0, 1.0) as f32
        };
        let x = SLIDER.x + KNOB / 2.0 + share * (SLIDER.w - KNOB);
        (x, SLIDER.y + SLIDER.h / 2.0)
    }

    fn slider_share(x: f32) -> f32 {
        ((x - SLIDER.x - KNOB / 2.0) / (SLIDER.w - KNOB)).clamp(0.0, 1.0)
    }

    pub fn width_at(&self, x: f32) -> f64 {
        let share = Self::slider_share(x);
        if self.seek_seconds().is_some() {
            (1.0 + f64::from(share) * 59.0).round()
        } else {
            (3.0 + f64::from(share) * 27.0).round()
        }
    }

    pub fn next_width(&self, up: bool) -> f64 {
        let w = self.edge().width_mm;
        if up {
            (w + 1.0).floor().min(30.0)
        } else {
            (w - 1.0).ceil().max(3.0)
        }
    }

    /// Every control on screen, in the order that Tab visits them.
    pub fn controls(&self) -> Vec<(Id, Rect)> {
        let row = self.row();
        let mut all: Vec<_> = row
            .shown
            .iter()
            .map(|&(app, r)| (Id::App(app), r))
            .collect();
        all.extend(row.more.map(|(r, _)| (Id::More, r)));
        all.push((Id::Add, row.add));
        all.extend(SPOTS.map(|spot| {
            let place = match (self.label(spot), spot) {
                (Some((place, _)), _) => place,
                (None, Spot::Corner(corner)) => self.pad.spot_box(corner),
                // An edge always has a label.
                (None, Spot::Edge(_)) => rect(0.0, 0.0, 0.0, 0.0),
            };
            (Id::Spot(spot), place)
        }));
        if !self.general {
            if matches!(self.spot, Spot::Edge(_)) {
                all.push((Id::Page(Page::Slide), SLIDE_PAGE));
                all.push((Id::Page(Page::Tap), TAP_PAGE));
            } else {
                for (i, gesture) in [Gesture::Tap, Gesture::DoubleTap, Gesture::Hold]
                    .into_iter()
                    .enumerate()
                {
                    all.push((
                        Id::Gesture(gesture),
                        rect(24.0 + 92.0 * i as f32, 388.0, 88.0, 30.0),
                    ));
                }
            }
            if self.app.is_some() {
                if self.is_changed() {
                    all.push((Id::Undo, UNDO));
                }
                all.push((Id::Gestures, GESTURES));
            }
        }
        if self.general {
            for (i, screen) in SCREENS.into_iter().enumerate() {
                let place = rect(40.0 + i as f32 * 102.0, 455.0, 96.0, 38.0);
                all.push((Id::Screen(screen), place));
            }
            all.push((Id::LevelBar, rect(380.0, 434.0, 300.0, 38.0)));
            all.push((Id::Startup, rect(380.0, 482.0, 300.0, 38.0)));
            all.push((Id::Updates, rect(380.0, 530.0, 300.0, 38.0)));
        } else if self.page() == Page::Tap {
            for (i, tile) in Tile::ALL.into_iter().enumerate() {
                all.push((Id::Tap(tile), tile_place(i)));
            }
            if matches!(self.spot, Spot::Corner(_)) {
                all.push((Id::Tap(Tile::SeekForward), tile_place(6)));
                all.push((Id::Tap(Tile::SeekBackward), tile_place(7)));
                all.push((Id::CornerWidth, rect(440.0, 552.0, 256.0, 30.0)));
                if self.gesture == Gesture::DoubleTap {
                    all.push((Id::DoubleTapCorners, rect(440.0, 494.0, 256.0, 34.0)));
                } else if self.gesture == Gesture::Hold {
                    all.push((Id::HoldTime, rect(440.0, 509.0, 256.0, 22.0)));
                }
                if self.seek_seconds().is_some() {
                    all.push((Id::Width, SLIDER));
                }
            }
            if matches!(self.tap(), TapAction::Shortcut(_)) {
                all.push((Id::TapKeys, rect(440.0, 450.0, 256.0, 38.0)));
            }
        } else {
            for (i, action) in Action::ALL.into_iter().enumerate() {
                all.push((Id::Action(action), tile_place(i)));
            }
            let action = self.edge().action;
            if action != Action::Off {
                all.push((Id::Width, SLIDER));
            }
            if action == Action::Shortcuts {
                let mut keys = [Id::Forward, Id::Back];
                // The first one is always for sliding up or right.
                if self.edge().reversed {
                    keys.reverse();
                }
                all.push((keys[0], rect(440.0, 512.0, 256.0, 30.0)));
                all.push((keys[1], rect(440.0, 548.0, 256.0, 30.0)));
            } else if action != Action::Off {
                // The chosen button shows the action phrase, which is wider than a direction word.
                let (first, second) = if self.edge().reversed {
                    (100.0, 150.0)
                } else {
                    (150.0, 100.0)
                };
                all.push((Id::Direction(false), rect(440.0, 534.0, first, 44.0)));
                all.push((
                    Id::Direction(true),
                    rect(440.0 + first + 6.0, 534.0, second, 44.0),
                ));
            }
        }
        all.push((Id::General, rect(636.0, 10.0, 36.0, 32.0)));
        all.push((Id::Close, rect(672.0, 10.0, 36.0, 32.0)));
        all
    }

    /// The place of a spot's label, and the line that leads to it. A corner
    /// without a tap has a label only while it is selected, or if the selected
    /// program turned its tap off.
    fn label(&self, spot: Spot) -> Option<(Rect, [Point; 3])> {
        let taps = self.label_action(spot).1 != TapAction::Off;
        let (start, to_right, height) = match spot {
            Spot::Edge(edge) => {
                let callout = self.pad.callout(edge);
                let height = if taps { LABEL.1 + TAP_LINE } else { LABEL.1 };
                (callout.start, callout.to_right, height)
            }
            Spot::Corner(corner) => {
                if !taps && self.spot != spot && !self.changes_tap(spot) {
                    return None;
                }
                let to_right = matches!(corner, Corner::TopRight | Corner::BottomRight);
                (self.pad.spot_center(corner), to_right, LABEL.1)
            }
        };
        let (gap, top) = label_row(spot);
        let anchor = if let Spot::Corner(corner) = spot {
            let bounds = self.pad.spot_box(corner);
            if to_right {
                bounds.x + bounds.w
            } else {
                bounds.x
            }
        } else {
            start.0
        };
        // The text begins beside the start of the line and stays in the window.
        let (text, x, width, out) = if to_right {
            let text = anchor + gap;
            (text, text, LABEL.0.min(WIDTH - 12.0 - text), -1.0)
        } else {
            let text = anchor - gap;
            let x = (text - LABEL.0).max(20.0);
            (text, x, text - x, 1.0)
        };
        let y = top + 14.0;
        let line = [start, (text + 18.0 * out, y), (text + 6.0 * out, y)];
        Some((rect(x, top, width, height), line))
    }

    pub fn place(&self, id: Id) -> Option<Rect> {
        let mut controls = self.controls().into_iter();
        controls.find(|(other, _)| *other == id).map(|(_, r)| r)
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Id> {
        let mut controls = self.controls().into_iter();
        // A corner without a label has the box around its spot as its place,
        // which is larger than the spot. Only `corner_at` finds it by that.
        let control = controls.find(|&(id, r)| {
            let bare = matches!(id, Id::Spot(spot @ Spot::Corner(_)) if self.label(spot).is_none());
            !bare && contains(r, x, y)
        });
        control.map(|(id, _)| id).or_else(|| {
            // A corner spot is small, so it goes before the bars.
            let corner = self.pad.corner_at((x, y)).map(Spot::Corner);
            let spot = corner.or_else(|| self.pad.hit((x, y), &self.widths()).map(Spot::Edge));
            spot.map(Id::Spot)
        })
    }

    fn is_chosen(&self, id: Id) -> bool {
        match id {
            Id::App(app) => self.app == app,
            Id::Spot(spot) => self.spot == spot,
            Id::Page(page) => self.page() == page,
            Id::DoubleTapCorners => self.double_enabled(self.spot),
            Id::Gesture(gesture) => self.gesture == gesture,
            Id::Tap(tile) => tile_of(&self.tap()) == tile,
            Id::Action(action) => self.edge().action == action,
            Id::Direction(reversed) => self.edge().reversed == reversed,
            Id::General => self.general,
            Id::Screen(screen) => self.config.brightness_screen == screen,
            _ => false,
        }
    }

    /// Whether the setting of a control comes from the normal setup, because
    /// the selected program does not change it.
    fn is_inherited(&self, id: Id) -> bool {
        let Some(app) = self.app.and_then(|i| self.config.apps.get(i)) else {
            return false;
        };
        if matches!(id, Id::Tap(_) | Id::TapKeys) || (id == Id::Width && self.page() == Page::Tap) {
            return !self.config.has_override(self.app, self.spot, self.gesture);
        }
        let change = app.edge(self.selected_edge());
        match id {
            Id::Action(_) => change.action.is_none(),
            Id::Direction(_) => change.reversed.is_none(),
            Id::Width => change.width_mm.is_none(),
            Id::Forward => change.forward.is_none(),
            Id::Back => change.back.is_none(),
            _ => false,
        }
    }

    /// How a choice looks. A chosen one that comes from the normal setup is
    /// dashed instead of solid.
    fn look(&self, id: Id) -> Look {
        match (self.is_chosen(id), self.is_inherited(id)) {
            (false, _) => Look::Plain,
            (true, true) => Look::Inherited,
            (true, false) => Look::Chosen,
        }
    }

    /// The control after or before the focus. Tab treats a set of choices as
    /// one stop and lands on the chosen one.
    pub fn next_group(&self, back: bool) -> Id {
        let mut stops: Vec<Id> = Vec::new();
        for (id, _) in self.controls() {
            match stops.iter_mut().find(|s| same_group(**s, id)) {
                Some(stop) if self.is_chosen(id) => *stop = id,
                Some(_) => {}
                None => stops.push(id),
            }
        }
        let now = stops.iter().position(|s| same_group(*s, self.focus));
        let step = if back { stops.len() - 1 } else { 1 };
        now.map_or(stops[0], |i| stops[(i + step) % stops.len()])
    }

    /// The next choice in the same set. `row` moves to the row of tiles below
    /// or above.
    pub fn next_choice(&self, back: bool, row: bool) -> Id {
        let mut choices: Vec<_> = self.controls().into_iter().map(|(id, _)| id).collect();
        choices.retain(|id| same_group(*id, self.focus));
        // An edit of the settings file can hide the control with the focus.
        let Some(now) = choices.iter().position(|id| *id == self.focus) else {
            return self.focus;
        };
        if row && matches!(self.focus, Id::Action(_) | Id::Tap(_)) {
            let col = now % COLUMNS;
            let next = if back {
                if now >= COLUMNS {
                    now - COLUMNS
                } else {
                    let last_row = (choices.len() - 1 - col) / COLUMNS;
                    last_row * COLUMNS + col
                }
            } else if now + COLUMNS < choices.len() {
                now + COLUMNS
            } else {
                col
            };
            return choices[next];
        }
        let step = if back { choices.len() - 1 } else { 1 };
        choices[(now + step) % choices.len()]
    }

    fn colors(&self) -> &'static Colors {
        if self.light { &LIGHT } else { &DARK }
    }

    /// Returns `None` if Windows has no memory for a bitmap. Nothing without
    /// pixels is kept, so the next call tries again.
    pub fn draw(&mut self, scale: f32) -> Option<&Canvas> {
        if self.still.is_none() {
            if self.empty.is_none() {
                self.empty = self.draw_empty(scale);
            }
            let base = copy(self.empty.as_ref()?)?;
            self.still = Some(self.paint_controls(base, scale));
        }
        let still = self.still.as_ref()?;
        let mut canvas = match self.frame.take() {
            Some(mut frame) => {
                frame.pixels_mut().copy_from_slice(still.pixels());
                frame
            }
            None => copy(still)?,
        };
        let colors = self.colors();
        let shown = Shown {
            widths: self.widths(),
            taps: self.corner_taps(),
            selected: self.spot,
        };
        self.pad
            .draw_moving(&mut canvas, &shown, scale, MARGIN, &colors.pad);
        let mut painter = Painter {
            canvas,
            scale,
            colors,
        };
        for spot in SPOTS {
            self.draw_label(&mut painter, spot);
        }
        if let Some((place, name)) = self.tooltip() {
            let c = painter.colors;
            painter.fill(place, 8.0, c.text);
            painter.text(name, FONT, 11.5, Align::Center, place, c.on_text);
        }
        Some(self.frame.insert(painter.canvas))
    }

    fn draw_empty(&mut self, scale: f32) -> Option<Canvas> {
        let colors = self.colors();
        let size = |length: f32| ((length + 2.0 * MARGIN) * scale).round() as i32;
        let mut canvas = Canvas::new(size(WIDTH), size(HEIGHT));
        if canvas.pixels().is_empty() {
            return None;
        }
        draw_window_shadow(&mut canvas, scale);
        let mut p = Painter {
            canvas,
            scale,
            colors,
        };
        let window = rect(0.0, 0.0, WIDTH, HEIGHT);
        p.fill(window, CORNER, colors.window);
        let rim = rect(0.5, 0.5, WIDTH - 1.0, HEIGHT - 1.0);
        let strength = if self.light { 0x90 } else { 0x16 };
        p.outline(rim, CORNER, 1.0, strength << 24 | 0xFF_FF_FF);
        self.pad
            .draw_still(&mut p.canvas, scale, MARGIN, &colors.pad);
        let title = rect(22.0, 10.0, 200.0, 32.0);
        p.text("touchpad", BOLD, 16.0, Align::Left, title, colors.text);
        Some(p.canvas)
    }

    fn paint_controls(&mut self, canvas: Canvas, scale: f32) -> Canvas {
        let colors = self.colors();
        let mut p = Painter {
            canvas,
            scale,
            colors,
        };
        if let Some(problem) = &self.problem {
            let place = rect(40.0, 366.0, 640.0, 18.0);
            p.text(problem, FONT, 12.0, Align::Center, place, colors.problem);
        }
        let controls = self.controls();
        if self.general {
            let place = rect(40.0, 430.0, 300.0, 18.0);
            p.text(
                "Brightness changes",
                BOLD,
                13.0,
                Align::Left,
                place,
                colors.text,
            );
        } else if self.page() == Page::Tap {
            if let Some(seconds) = self.seek_seconds() {
                let place = rect(440.0, 434.0, 256.0, 18.0);
                p.text(
                    tile_name(tile_of(&self.tap())),
                    BOLD,
                    13.0,
                    Align::Left,
                    place,
                    colors.text,
                );
                p.text(
                    &format!("{seconds} s"),
                    BOLD,
                    13.0,
                    Align::Right,
                    place,
                    colors.text,
                );
            } else if matches!(self.spot, Spot::Edge(_))
                || matches!(self.tap(), TapAction::Shortcut(_))
            {
                draw_tap_text(&mut p, &self.tap());
            }
        } else if self.edge().action != Action::Off {
            let place = rect(440.0, 434.0, 256.0, 18.0);
            p.text("Width", BOLD, 13.0, Align::Left, place, colors.text);
            let value = format!("{} mm", self.edge().width_mm);
            p.text(&value, BOLD, 13.0, Align::Right, place, colors.text);
        } else {
            note(
                &mut p,
                486.0,
                "This edge works like",
                "the rest of the pad.",
            );
        }
        if !self.general
            && let Spot::Corner(corner) = self.spot
        {
            let width = self.config.corner_widths[corner as usize];
            if self.gesture == Gesture::Hold {
                let seconds = f32::from(self.config.hold_tenths[corner as usize]) / 10.0;
                p.text(
                    &format!("Hold   {seconds:.1} s"),
                    BOLD,
                    13.0,
                    Align::Center,
                    rect(440.0, 491.0, 256.0, 18.0),
                    colors.text,
                );
            }
            p.text(
                &format!("Width   {width} mm"),
                BOLD,
                13.0,
                Align::Center,
                rect(440.0, 532.0, 256.0, 18.0),
                colors.text,
            );
        }
        if self.app.is_some() && !self.general {
            self.draw_status(&mut p);
        }
        for &(id, place) in &controls {
            self.draw_control(&mut p, id, place);
        }
        let off = self.app.and_then(|i| self.config.apps.get(i));
        if off.is_some_and(|app| !app.gestures) && !self.general {
            // The settings still work, so the window colour only lies over them.
            p.fill(SETTINGS, 0.0, colors.window & 0x00_FF_FF_FF | 0xA6_00_00_00);
        }
        for (id, place) in controls {
            if self.show_focus && self.focus == id {
                let ring = rect(place.x - 3.0, place.y - 3.0, place.w + 6.0, place.h + 6.0);
                p.outline(ring, 13.0, 2.0, colors.text);
            }
        }
        p.canvas
    }

    /// Says whether the selected program changes the open page.
    fn draw_status(&self, p: &mut Painter) {
        let c = p.colors;
        let name = self
            .app
            .and_then(|i| self.entries.get(i))
            .map_or("", |e| &e.name);
        let (text, color) = if self.is_changed() {
            (format!("Changed for {name}"), c.touched)
        } else {
            ("Same as all apps".to_string(), c.dim)
        };
        let (text, place) = if matches!(self.spot, Spot::Corner(_)) {
            let text = if self.is_changed() {
                "Changed"
            } else {
                "Inherited"
            };
            (text.to_string(), rect(302.0, 394.0, 76.0, 20.0))
        } else {
            (text, STATUS)
        };
        p.text(&text, FONT, 12.0, Align::Left, place, color);
    }

    /// The line from a strip or a corner spot to the name of what it does.
    fn draw_label(&self, p: &mut Painter, spot: Spot) {
        let c = p.colors;
        let Some((place, line)) = self.label(spot) else {
            return;
        };
        let (gesture, tap) = self.label_action(spot);
        let bright = self.spot == spot || self.hover == Some(Id::Spot(spot));
        let lit = matches!(spot, Spot::Edge(edge) if self.pad.is_lit(edge));
        let (name, line_color) = if lit {
            (c.touched, c.touched)
        } else if bright {
            (c.text, c.text)
        } else {
            (c.dim, c.dim & 0x00_FF_FF_FF | 0xA0_00_00_00)
        };
        p.line(&line, 1.4, line_color);
        let (x, y) = line[0];
        p.fill(
            rect(x - 3.4, y - 3.4, 6.8, 6.8),
            3.4,
            line_color | 0xFF_00_00_00,
        );
        let align = if place.x > line[2].0 {
            Align::Left
        } else {
            Align::Right
        };
        let (title, hint, tap_line, changed) = match spot {
            Spot::Edge(edge) => {
                let settings = self.config.edge_in(self.app, edge);
                let tap_line = (tap != TapAction::Off).then(|| tap_hint(&tap));
                let changed = self.change_in(edge).is_some() || self.changes_tap(spot);
                (
                    action_name(settings.action),
                    hint(edge, &settings),
                    tap_line,
                    changed,
                )
            }
            Spot::Corner(_) => (
                tile_name(tile_of(&tap)),
                tap_hint(&tap).replacen("Tap", gesture_name(gesture), 1),
                None,
                self.changes_tap(spot),
            ),
        };
        let above = rect(place.x, place.y + 3.0, place.w, 21.0);
        p.text(title, BOLD, 17.0, align, above, name);
        let below = rect(place.x, place.y + 24.0, place.w, 16.0);
        p.text(&hint, FONT, 11.5, align, below, c.dim);
        if let Some(tap_line) = tap_line {
            let last = rect(place.x, place.y + 24.0 + TAP_LINE, place.w, 16.0);
            p.text(&tap_line, FONT, 11.5, align, last, c.dim);
        }
        if changed {
            // The dot is where the text begins.
            let (dot, text) = match align {
                Align::Right => (place.x + place.w - 3.5, place.x),
                _ => (place.x + 3.5, place.x + 11.0),
            };
            let (y, w) = (place.y - 10.0, place.w - 11.0);
            p.fill(rect(dot - 3.5, y - 3.5, 7.0, 7.0), 3.5, c.touched);
            let text = rect(text, y - 7.0, w, 14.0);
            p.text("Changed here", FONT, 10.0, align, text, c.touched);
        }
    }

    fn draw_control(&self, p: &mut Painter, id: Id, place: Rect) {
        let hover = self.hover == Some(id);
        let edge = self.edge();
        match id {
            // The labels are drawn with the parts that move.
            Id::Spot(_) => {}
            Id::Page(page) => {
                let color = p.button(place, 10.0, self.page() == page, hover);
                let text = match page {
                    Page::Slide => "Slide",
                    Page::Tap => "Tap",
                };
                p.text(text, BOLD, 11.5, Align::Center, place, color);
            }
            Id::Gesture(gesture) => {
                let color = p.button(place, 10.0, self.look(id), hover);
                p.text(
                    gesture_name(gesture),
                    BOLD,
                    11.5,
                    Align::Center,
                    place,
                    color,
                );
            }
            Id::DoubleTapCorners => {
                let color = p.button(place, 12.0, self.look(id), hover);
                let label = if self.double_enabled(self.spot) {
                    "Double tap   On"
                } else {
                    "Double tap   Off"
                };
                p.text(label, BOLD, 13.0, Align::Center, place, color);
            }
            Id::Tap(tile) => {
                let color = p.button(place, 12.0, self.look(id), hover);
                draw_tile(p, place, tile_icon(tile), tile_name(tile), color);
            }
            Id::TapKeys => {
                let capturing = self.capturing == Some(id);
                let text = if capturing {
                    "Press the keys".to_string()
                } else {
                    self.tap().to_string()
                };
                let look = match (self.app.is_some(), self.is_inherited(id)) {
                    _ if capturing => Look::Chosen,
                    (true, true) => Look::Inherited,
                    (true, false) => Look::Chosen,
                    (false, _) => Look::Plain,
                };
                let color = p.button(place, 10.0, look, hover);
                let inside = rect(place.x + 10.0, place.y, place.w - 20.0, place.h);
                p.text(&text, BOLD, 12.0, Align::Center, inside, color);
            }
            Id::App(None) => {
                let color = p.button(place, 10.0, self.app.is_none(), hover);
                p.text("All", BOLD, 11.5, Align::Center, place, color);
            }
            Id::App(Some(i)) => {
                let Some(entry) = self.entries.get(i) else {
                    return;
                };
                let selected = self.app == Some(i);
                let color = p.button(place, 10.0, selected, hover);
                let icon = rect(place.x + 5.0, place.y + 5.0, 20.0, 20.0);
                match &entry.icon {
                    Some(image) => p.image(image, icon),
                    None => {
                        let letter: String = entry
                            .name
                            .chars()
                            .take(1)
                            .flat_map(char::to_uppercase)
                            .collect();
                        p.text(&letter, BOLD, 13.0, Align::Center, icon, color);
                    }
                }
                if selected {
                    let name = rect(place.x + NAME_X, place.y, place.w - NAME_X - 10.0, place.h);
                    p.text(&entry.name, BOLD, 11.5, Align::Left, name, color);
                }
            }
            Id::More => {
                let color = p.button(place, 10.0, false, hover);
                let left = self.row().more.map_or(0, |(_, left)| left);
                let count = rect(place.x + 6.0, place.y, 26.0, place.h);
                p.text(&format!("+{left}"), BOLD, 11.5, Align::Center, count, color);
                let (x, y) = (place.x + place.w - 9.0, place.y + place.h / 2.0);
                p.line(
                    &[(x - 3.5, y - 1.5), (x, y + 2.0), (x + 3.5, y - 1.5)],
                    1.6,
                    color,
                );
            }
            Id::Add => {
                let color = p.button(place, 10.0, false, hover);
                let (x, y) = (place.x + place.w / 2.0, place.y + place.h / 2.0);
                p.line(&[(x - 5.0, y), (x + 5.0, y)], 1.8, color);
                p.line(&[(x, y - 5.0), (x, y + 5.0)], 1.8, color);
            }
            Id::Undo => {
                if hover {
                    p.fill(place, 8.0, p.colors.hover);
                }
                p.text("Undo", BOLD, 12.0, Align::Center, place, p.colors.text);
            }
            Id::Gestures => {
                let app = self.app.and_then(|i| self.config.apps.get(i));
                let on = app.is_none_or(|app| app.gestures);
                let text = if on {
                    "Gestures are on here"
                } else {
                    "Gestures are off here"
                };
                p.toggle(text, on, place, hover);
            }
            Id::General => p.icon_button(icons::GENERAL, place, self.general, hover),
            Id::Close => p.icon_button(icons::CLOSE, place, false, hover),
            Id::Action(action) => {
                let color = p.button(place, 12.0, self.look(id), hover);
                draw_tile(p, place, action_icon(action), action_name(action), color);
            }
            Id::Width | Id::CornerWidth | Id::HoldTime => {
                let c = p.colors;
                let knob = if id == Id::HoldTime
                    && let Spot::Corner(corner) = self.spot
                {
                    let share = f32::from(self.config.hold_tenths[corner as usize] - 5) / 45.0;
                    (
                        place.x + KNOB / 2.0 + share * (place.w - KNOB),
                        place.y + place.h / 2.0,
                    )
                } else if id == Id::CornerWidth
                    && let Spot::Corner(corner) = self.spot
                {
                    let share = f32::from(self.config.corner_widths[corner as usize] - 6) / 24.0;
                    (
                        place.x + KNOB / 2.0 + share * (place.w - KNOB),
                        place.y + place.h / 2.0,
                    )
                } else {
                    self.knob(edge.width_mm)
                };
                let track_y = place.y + (place.h - 6.0) / 2.0;
                let rest = if hover { c.hover } else { c.control };
                p.fill(rect(place.x, track_y, place.w, 6.0), 3.0, rest);
                p.fill(rect(place.x, track_y, knob.0 - place.x, 6.0), 3.0, c.text);
                let r = KNOB / 2.0;
                let ball = rect(knob.0 - r, knob.1 - r, KNOB, KNOB);
                p.fill(ball, r, c.text);
                if self.is_inherited(id) {
                    // A ring, because the width is not the program's own.
                    p.fill(
                        rect(ball.x + 3.0, ball.y + 3.0, KNOB - 6.0, KNOB - 6.0),
                        r - 3.0,
                        c.window,
                    );
                }
            }
            Id::Direction(reversed) => {
                let color = p.button(place, 12.0, self.look(id), hover);
                let (way, _) = directions(self.selected_edge(), reversed);
                let text = if self.is_chosen(id) {
                    result(self.selected_edge(), edge.action)
                } else {
                    way
                };
                p.icon_and_text(way_icon(way), text, place, color);
            }
            Id::Screen(screen) => {
                let name = match screen {
                    Screen::Laptop => "Laptop",
                    Screen::External => "External",
                    Screen::Both => "Both",
                };
                let color = p.button(place, 10.0, self.is_chosen(id), hover);
                p.text(name, BOLD, 12.0, Align::Center, place, color);
            }
            Id::LevelBar => {
                let on = self.config.level_bar;
                p.toggle("Show the level on screen", on, place, hover);
            }
            Id::Startup => {
                let on = self.config.start_with_windows;
                p.toggle("Start with Windows", on, place, hover);
            }
            Id::Updates => {
                let on = self.config.check_for_updates;
                p.toggle("Check for updates", on, place, hover);
            }
            Id::Forward | Id::Back => {
                let (shortcut, reversed) = if id == Id::Forward {
                    (&edge.forward, edge.reversed)
                } else {
                    (&edge.back, !edge.reversed)
                };
                let capturing = self.capturing == Some(id);
                let text = match shortcut {
                    _ if capturing => "Press the keys".to_string(),
                    Some(shortcut) => shortcut.to_string(),
                    None => "Not set".to_string(),
                };
                let look = match (
                    self.app.is_some(),
                    shortcut.is_some(),
                    self.is_inherited(id),
                ) {
                    _ if capturing => Look::Chosen,
                    (true, true, true) => Look::Inherited,
                    (true, true, false) => Look::Chosen,
                    _ => Look::Plain,
                };
                let color = p.button(place, 10.0, look, hover);
                let (way, _) = directions(self.selected_edge(), reversed);
                p.icon_and_text(way_icon(way), &text, place, color);
            }
        }
    }
}

/// Where the label of each spot is: how far to the side of the start of its
/// line the text begins, and how far down the label is. Each side of the pad has
/// four labels under each other.
fn label_row(spot: Spot) -> (f32, f32) {
    match spot {
        Spot::Corner(Corner::TopLeft) => (30.0, 62.0),
        Spot::Edge(Edge::Left) => (60.0, 124.0),
        Spot::Corner(Corner::BottomLeft) => (8.0, 232.0),
        Spot::Edge(Edge::Bottom) => (60.0, 294.0),
        Spot::Edge(Edge::Top) => (55.0, 62.0),
        Spot::Corner(Corner::TopRight) => (14.0, 148.0),
        Spot::Edge(Edge::Right) => (55.0, 234.0),
        Spot::Corner(Corner::BottomRight) => (40.0, 322.0),
    }
}

/// The place of an action on either page.
fn tile_place(i: usize) -> Rect {
    let x = 24.0 + (i % COLUMNS) as f32 * 133.0;
    let y = 430.0 + (i / COLUMNS) as f32 * 52.0;
    rect(x, y, 125.0, 44.0)
}

fn draw_tile(p: &mut Painter, place: Rect, icon: Icon, name: &str, color: u32) {
    const ICON: f32 = 18.0;
    let icon_x = place.x + 9.0;
    let icon_y = place.y + (place.h - ICON) / 2.0;
    p.icon(icon, icon_x, icon_y, ICON, color);
    let label_x = icon_x + ICON + 6.0;
    let label = rect(label_x, place.y, place.x + place.w - label_x - 4.0, place.h);
    p.text(name, BOLD, 11.5, Align::Left, label, color);
}

/// Two dim lines in the space beside the tiles.
fn note(p: &mut Painter, top: f32, first: &str, second: &str) {
    let dim = p.colors.dim;
    for (text, y) in [(first, top), (second, top + 18.0)] {
        let place = rect(440.0, y, 256.0, 18.0);
        p.text(text, FONT, 12.5, Align::Center, place, dim);
    }
}

/// What the Tap page says beside its tiles.
fn draw_tap_text(p: &mut Painter, tap: &TapAction) {
    let c = p.colors;
    match tap {
        TapAction::Shortcut(_) => {
            let place = rect(440.0, 430.0, 256.0, 18.0);
            let text = "Click to record other keys.";
            p.text(text, FONT, 12.0, Align::Left, place, c.dim);
        }
        TapAction::Off => note(p, 460.0, "A tap here clicks,", "as it does now."),
        _ => note(p, 460.0, "A tap here does this", "instead of a click."),
    }
}

fn gesture_name(gesture: Gesture) -> &'static str {
    match gesture {
        Gesture::Tap => "Tap",
        Gesture::DoubleTap => "Double tap",
        Gesture::Hold => "Hold",
    }
}

fn seek_with_seconds(action: TapAction, seconds: u32) -> TapAction {
    if matches!(action, TapAction::SeekBackward(_)) {
        TapAction::SeekBackward(seconds)
    } else {
        TapAction::SeekForward(seconds)
    }
}

fn tile_of(tap: &TapAction) -> Tile {
    match tap {
        TapAction::SeekBackward(_) => Tile::SeekBackward,
        TapAction::SeekForward(_) => Tile::SeekForward,
        TapAction::Mute => Tile::Mute,
        TapAction::PlayPause => Tile::PlayPause,
        TapAction::Next => Tile::Next,
        TapAction::Previous => Tile::Previous,
        TapAction::Shortcut(_) => Tile::Shortcut,
        TapAction::Off => Tile::Off,
    }
}

fn tile_name(tile: Tile) -> &'static str {
    match tile {
        Tile::SeekBackward => "Seek back",
        Tile::SeekForward => "Seek ahead",
        Tile::Mute => "Mute",
        Tile::PlayPause => "Play",
        Tile::Next => "Next",
        Tile::Previous => "Previous",
        Tile::Shortcut => "Shortcut",
        Tile::Off => "Off",
    }
}

fn tile_icon(tile: Tile) -> Icon {
    match tile {
        Tile::SeekBackward => icons::LEFT,
        Tile::SeekForward => icons::RIGHT,
        Tile::Mute => icons::MUTE,
        Tile::PlayPause => icons::PLAY_PAUSE,
        Tile::Next => icons::TRACK,
        Tile::Previous => icons::PREVIOUS,
        Tile::Shortcut => icons::KEYS,
        Tile::Off => icons::OFF,
    }
}

/// What a tap does, for the line under a name.
fn tap_hint(tap: &TapAction) -> String {
    let text = match tap {
        TapAction::SeekBackward(seconds) => return format!("Tap to rewind {seconds} s"),
        TapAction::SeekForward(seconds) => return format!("Tap to skip {seconds} s"),
        TapAction::Mute => "Tap to mute",
        TapAction::PlayPause => "Tap to pause",
        TapAction::Next => "Tap for next track",
        TapAction::Previous => "Tap for previous",
        TapAction::Shortcut(keys) => return format!("Tap for {keys}"),
        TapAction::Off => "Tap still clicks",
    };
    text.to_string()
}

fn widths(config: &Config, app: Option<usize>) -> Widths {
    EDGES.map(|edge| {
        let settings = config.edge_in(app, edge);
        (settings.action != Action::Off).then_some(settings.width_mm as f32)
    })
}

/// Returns `None` if Windows has no memory for the copy.
fn copy(from: &Canvas) -> Option<Canvas> {
    let copy = Canvas::from_pixels(from.width, from.height, from.pixels());
    (!copy.pixels().is_empty()).then_some(copy)
}

/// The name of a program. Without one of its own, it is the product without
/// numbers, or the file.
pub fn display_name(app: &App) -> String {
    let own = app.name.clone();
    let product = app.product.as_deref().map(without_numbers);
    let mut names = own.into_iter().chain(product);
    let name = names.find(|name| !name.trim().is_empty());
    name.unwrap_or_else(|| match app.program.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.eq_ignore_ascii_case("exe") => {
            stem.to_string()
        }
        _ => app.program.clone(),
    })
}

/// An icon for a menu: the icon smaller, or the first letter of the name on grey.
pub fn small_icon(icon: Option<&Canvas>, name: &str, size: i32) -> Canvas {
    let mut canvas = Canvas::new(size, size);
    let whole = Rect {
        x: 0.0,
        y: 0.0,
        w: size as f32,
        h: size as f32,
    };
    if let Some(icon) = icon {
        canvas.image(icon, whole);
        return canvas;
    }
    canvas.fill(whole, size as f32 / 4.0, 0xFF_80_88_90);
    let letter: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    let style = Style {
        font: BOLD,
        size: size as f32 * 0.7,
        align: Align::Center,
    };
    canvas.text(&letter, style, whole, 0xFF_FF_FF_FF);
    canvas
}

const SCREENS: [Screen; 3] = [Screen::Laptop, Screen::External, Screen::Both];

/// Whether both controls are choices for the same setting.
fn same_group(a: Id, b: Id) -> bool {
    discriminant(&a) == discriminant(&b)
}

fn action_name(action: Action) -> &'static str {
    match action {
        Action::Volume => "Volume",
        Action::Brightness => "Brightness",
        Action::VideoSeek => "Video",
        Action::Track => "Track",
        Action::Scroll => "Scroll",
        Action::Zoom => "Zoom",
        Action::Shortcuts => "Shortcuts",
        Action::Windows => "Windows",
        Action::Off => "Off",
    }
}

fn action_icon(action: Action) -> Icon {
    match action {
        Action::Volume => icons::VOLUME,
        Action::Brightness => icons::BRIGHTNESS,
        Action::VideoSeek => icons::VIDEO,
        Action::Track => icons::TRACK,
        Action::Scroll => icons::SCROLL,
        Action::Zoom => icons::ZOOM,
        Action::Shortcuts => icons::KEYS,
        Action::Windows => icons::WINDOWS,
        Action::Off => icons::OFF,
    }
}

fn way_icon(way: &str) -> Icon {
    match way {
        "Up" => icons::UP,
        "Down" => icons::DOWN,
        "Right" => icons::RIGHT,
        _ => icons::LEFT,
    }
}

/// The directions for more and less.
fn directions(edge: Edge, reversed: bool) -> (&'static str, &'static str) {
    let (more, less) = match edge {
        Edge::Left | Edge::Right => ("Up", "Down"),
        Edge::Bottom | Edge::Top => ("Right", "Left"),
    };
    if reversed { (less, more) } else { (more, less) }
}

/// What more of an action does, for the button of the chosen direction.
fn result(edge: Edge, action: Action) -> &'static str {
    match action {
        Action::Volume => "Louder",
        Action::Brightness => "Brighter",
        Action::VideoSeek => "Forward",
        Action::Track => "Next track",
        Action::Scroll if edge.is_level() => "Scroll right",
        Action::Scroll => "Scroll up",
        Action::Zoom => "Zoom in",
        Action::Windows => "Next window",
        Action::Shortcuts | Action::Off => "",
    }
}

/// What sliding along the edge does, for the line under its name.
fn hint(edge: Edge, settings: &EdgeSettings) -> String {
    let (way, _) = directions(edge, settings.reversed);
    let result = match settings.action {
        Action::Volume => "for louder",
        Action::Brightness => "for brighter",
        Action::VideoSeek => "to go forward",
        Action::Track => "for next track",
        Action::Scroll if edge.is_level() => "to scroll right",
        Action::Scroll => "to scroll up",
        Action::Zoom => "to zoom in",
        Action::Windows => "for next window",
        Action::Shortcuts => return "Presses your keys".to_string(),
        Action::Off => return "Does nothing".to_string(),
    };
    format!("{way} {result}")
}

/// Darkens the space around the window, less with more distance.
fn draw_window_shadow(canvas: &mut Canvas, scale: f32) {
    let width = canvas.width as usize;
    // The middle of the window, and from there to where its corners begin.
    let middle = (WIDTH / 2.0 + MARGIN, HEIGHT / 2.0 + MARGIN + 5.0);
    let straight = (WIDTH / 2.0 - CORNER, HEIGHT / 2.0 - CORNER);
    for (index, pixel) in canvas.pixels_mut().iter_mut().enumerate() {
        let x = ((index % width) as f32 + 0.5) / scale;
        let y = ((index / width) as f32 + 0.5) / scale;
        let dx = ((x - middle.0).abs() - straight.0).max(0.0);
        let dy = ((y - middle.1).abs() - straight.1).max(0.0);
        let near = 1.0 - (dx.hypot(dy) - CORNER).max(0.0) / (MARGIN - 5.0);
        if near > 0.0 {
            *pixel = ((near * near * 90.0) as u32) << 24;
        }
    }
}

/// How a button looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Plain,
    Chosen,
    /// Chosen, but by the normal setup and not by the program.
    Inherited,
}

impl From<bool> for Look {
    fn from(chosen: bool) -> Self {
        if chosen { Look::Chosen } else { Look::Plain }
    }
}

/// Draws with sizes at 100% scaling.
struct Painter {
    canvas: Canvas,
    scale: f32,
    colors: &'static Colors,
}

impl Painter {
    fn scaled(&self, r: Rect) -> Rect {
        let s = self.scale;
        rect((r.x + MARGIN) * s, (r.y + MARGIN) * s, r.w * s, r.h * s)
    }

    fn fill(&mut self, r: Rect, radius: f32, color: u32) {
        self.canvas.fill(self.scaled(r), radius * self.scale, color);
    }

    fn outline(&mut self, r: Rect, radius: f32, thickness: f32, color: u32) {
        let (place, s) = (self.scaled(r), self.scale);
        self.canvas.outline(place, radius * s, thickness * s, color);
    }

    fn dashed_outline(&mut self, r: Rect, radius: f32, thickness: f32, color: u32) {
        let (place, s) = (self.scaled(r), self.scale);
        self.canvas
            .dashed_outline(place, radius * s, thickness * s, color);
    }

    fn image(&mut self, image: &Canvas, r: Rect) {
        let place = self.scaled(r);
        self.canvas.image(image, place);
    }

    fn text(&mut self, text: &str, font: PCWSTR, size: f32, align: Align, r: Rect, color: u32) {
        let style = Style {
            font,
            size: size * self.scale,
            align,
        };
        self.canvas.text(text, style, self.scaled(r), color);
    }

    fn line(&mut self, points: &[Point], thickness: f32, color: u32) {
        let s = self.scale;
        let place = |&(x, y): &Point| ((x + MARGIN) * s, (y + MARGIN) * s);
        let points: Vec<_> = points.iter().map(place).collect();
        self.canvas.line(&points, thickness * s, color);
    }

    /// Fills a button and returns the colour for what is on it.
    fn button(&mut self, r: Rect, radius: f32, look: impl Into<Look>, hover: bool) -> u32 {
        let c = self.colors;
        let look = look.into();
        let (back, front) = match (look, hover) {
            (Look::Chosen, _) => (c.text, c.on_text),
            (Look::Inherited, false) => (c.control, c.text),
            (_, true) => (c.hover, c.text),
            (Look::Plain, false) => (c.control, c.dim),
        };
        self.fill(r, radius, back);
        if look == Look::Inherited {
            // Inside the button, so that the outline is not cut by its neighbours.
            let inner = rect(r.x + 0.75, r.y + 0.75, r.w - 1.5, r.h - 1.5);
            self.dashed_outline(inner, radius - 0.75, 1.5, c.text);
        }
        front
    }

    /// A button without a background until the mouse is on it.
    fn icon_button(&mut self, icon: Icon, r: Rect, chosen: bool, hover: bool) {
        let color = if chosen || hover {
            self.button(r, 8.0, chosen, hover)
        } else {
            self.colors.dim
        };
        let (x, y) = (r.x + (r.w - icon.size) / 2.0, r.y + (r.h - icon.size) / 2.0);
        self.icon(icon, x, y, icon.size, color);
    }

    fn icon(&mut self, icon: Icon, x: f32, y: f32, size: f32, color: u32) {
        let share = size / icon.size;
        for stroke in icon.strokes {
            let points = stroke.points().into_iter();
            let points: Vec<_> = points
                .map(|(px, py)| (x + px * share, y + py * share))
                .collect();
            self.line(&points, icon.thickness * share, color);
        }
    }

    /// Puts both next to each other in the middle.
    fn icon_and_text(&mut self, icon: Icon, text: &str, r: Rect, color: u32) {
        const ICON: f32 = 15.0;
        const GAP: f32 = 7.0;
        let style = Style {
            font: BOLD,
            size: 12.0 * self.scale,
            align: Align::Left,
        };
        // One pixel more, so that rounding does not shorten the text.
        let wide = self.canvas.text_width(text, style) / self.scale + 1.0;
        let wide = wide.min(r.w - ICON - GAP - 12.0);
        let x = r.x + (r.w - ICON - GAP - wide) / 2.0;
        self.icon(icon, x, r.y + (r.h - ICON) / 2.0, ICON, color);
        let place = rect(x + ICON + GAP, r.y, wide, r.h);
        self.text(text, BOLD, 12.0, Align::Left, place, color);
    }

    fn toggle(&mut self, label: &str, on: bool, r: Rect, hover: bool) {
        let c = self.colors;
        self.text(label, BOLD, 13.0, Align::Left, r, c.text);
        let switch = rect(r.x + r.w - 44.0, r.y + r.h / 2.0 - 13.0, 44.0, 26.0);
        let (back, knob) = match (on, hover) {
            (true, _) => (c.text, c.on_text),
            (false, true) => (c.hover, c.text),
            (false, false) => (c.hover, c.dim),
        };
        self.fill(switch, 13.0, back);
        let x = switch.x + if on { 21.0 } else { 3.0 };
        self.fill(rect(x, switch.y + 3.0, 20.0, 20.0), 10.0, knob);
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    const PAD: (f64, f64) = (117.0, 72.0);
    /// The sizes of touchpads that the labels have to fit.
    const PADS: [(f64, f64); 5] = [
        (117.0, 72.0),
        (160.0, 100.0),
        (90.0, 60.0),
        (150.0, 75.0),
        (170.0, 110.0),
    ];
    const LEFT: Spot = Spot::Edge(Edge::Left);
    const TOP_RIGHT: Spot = Spot::Corner(Corner::TopRight);
    const BOTTOM_LEFT: Spot = Spot::Corner(Corner::BottomLeft);

    fn view() -> View {
        crate::fonts::add();
        View::new(Config::default(), PAD, true)
    }

    /// A normal setup and `count` programs that each have a name and a product.
    fn programs(count: usize) -> Config {
        let mut config = Config::default();
        config.apps = (0..count)
            .map(|i| {
                App::new(
                    format!("program{i}.exe"),
                    Some(format!("Program number {i}")),
                )
            })
            .collect();
        config
    }

    fn view_with(config: Config) -> View {
        crate::fonts::add();
        View::new(config, PAD, true)
    }

    fn change(action: Action) -> EdgeChange {
        EdgeChange {
            action: Some(action),
            ..Default::default()
        }
    }

    fn width(width_mm: f64) -> EdgeChange {
        EdgeChange {
            width_mm: Some(width_mm),
            ..Default::default()
        }
    }

    fn shortcut(text: &str) -> Shortcut {
        text.to_string().try_into().unwrap()
    }

    fn pressing(text: &str) -> TapAction {
        TapAction::Shortcut(shortcut(text))
    }

    /// A program that changes the slide and the tap of every spot, so that
    /// every label shows all of its lines.
    fn every_label() -> Config {
        let mut config = programs(1);
        for spot in SPOTS {
            config.set_tap(Some(0), spot, Some(pressing("Ctrl+Shift+PageDown")));
            if let Spot::Edge(edge) = spot {
                config.set_edge(Some(0), edge, change(Action::Track));
            }
        }
        config
    }

    /// The space of a label, with the line above it that says what changed.
    fn space(place: Rect) -> Rect {
        rect(place.x, place.y - 17.0, place.w, place.h + 17.0)
    }

    fn apart(a: Rect, b: Rect) -> bool {
        a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y
    }

    #[test]
    fn a_click_finds_every_control() {
        let mut config = programs(3);
        config.left.action = Action::Shortcuts;
        config.apps[0].left = change(Action::Zoom);
        config.set_tap(None, LEFT, Some(TapAction::Mute));
        config.set_tap(None, TOP_RIGHT, Some(TapAction::PlayPause));
        config.set_tap(Some(0), BOTTOM_LEFT, Some(pressing("Ctrl+W")));
        let mut view = view_with(config);
        for app in [None, Some(0), Some(1)] {
            view.select(app);
            for (spot, page) in SPOTS
                .into_iter()
                .flat_map(|spot| [(spot, Page::Slide), (spot, Page::Tap)])
            {
                view.select_spot(spot);
                view.open_page(page);
                for general in [false, true] {
                    view.general = general;
                    for (id, r) in view.controls() {
                        assert!(r.x >= 0.0 && r.x + r.w <= WIDTH, "{id:?}");
                        assert!(r.y >= 0.0 && r.y + r.h <= HEIGHT, "{id:?}");
                        let hit = view.hit(r.x + r.w / 2.0, r.y + r.h / 2.0);
                        assert_eq!(hit, Some(id), "{app:?} {spot:?} {page:?} {general}");
                    }
                }
            }
            // The spot itself is found too, with or without a label.
            for corner in CORNERS {
                let (x, y) = view.pad.spot_center(corner);
                assert_eq!(view.hit(x, y), Some(Id::Spot(Spot::Corner(corner))));
            }
        }
    }

    #[test]
    fn a_corner_without_a_label_is_found_only_on_its_spot() {
        let mut config = Config::default();
        config.corner_widths = [30; 4];
        for size in PADS {
            let view = View::new(config.clone(), size, true);
            for corner in CORNERS {
                let spot = Spot::Corner(corner);
                assert!(view.label(spot).is_none());
                // The keyboard still reaches it, and outlines this box.
                let r = view.place(Id::Spot(spot)).unwrap();
                let mut beside = 0;
                for (i, j) in (0..=20).flat_map(|i| (0..=20).map(move |j| (i, j))) {
                    let x = r.x + r.w * i as f32 / 21.0;
                    let y = r.y + r.h * j as f32 / 21.0;
                    let drawn = view.pad.corner_at((x, y)) == Some(corner);
                    let found = view.hit(x, y) == Some(Id::Spot(spot));
                    assert_eq!(found, drawn, "{size:?} {corner:?} {x} {y}");
                    beside += u32::from(!drawn);
                }
                assert!(beside > 0, "the box has room beside the spot");
            }
        }
    }

    #[test]
    fn labels_do_not_cover_each_other_on_any_pad() {
        for size in PADS {
            let mut view = View::new(every_label(), size, true);
            view.select(Some(0));
            let places = SPOTS.map(|spot| space(view.label(spot).unwrap().0));
            for (i, &a) in places.iter().enumerate() {
                for &b in &places[..i] {
                    assert!(apart(a, b), "{size:?}: {a:?} {b:?}");
                }
                for corner in CORNERS {
                    let spot = view.pad.spot_box(corner);
                    assert!(apart(a, spot), "{size:?}: {a:?} {corner:?}");
                }
                // Room for the longest of the fixed lines.
                assert!(a.w >= 125.0, "{size:?}: {a:?}");
            }
        }
    }

    #[test]
    fn labels_stay_clear_of_the_row_and_the_status_line() {
        for size in PADS {
            let mut view = View::new(every_label(), size, true);
            view.select(Some(0));
            for spot in SPOTS {
                let place = space(view.label(spot).unwrap().0);
                assert!(place.y >= ROW.y + ROW.h + 4.0, "{size:?} {spot:?}");
                // The line under the pad begins with the buttons of the pages.
                assert!(place.y + place.h <= 386.0, "{size:?} {spot:?} {place:?}");
                assert!(place.x >= 0.0 && place.x + place.w <= WIDTH, "{place:?}");
            }
        }
    }

    #[test]
    fn a_corner_has_a_label_only_if_it_taps_or_is_selected() {
        let mut view = view();
        assert!(view.label(TOP_RIGHT).is_none());
        view.select_spot(TOP_RIGHT);
        assert!(view.label(TOP_RIGHT).is_some());
        view.select_spot(LEFT);
        view.config.set_tap(None, TOP_RIGHT, Some(TapAction::Mute));
        assert!(view.label(TOP_RIGHT).is_some());
        // A program that turns it off shows that change.
        view.config.apps = programs(1).apps;
        view.select(Some(0));
        view.config
            .set_tap(Some(0), TOP_RIGHT, Some(TapAction::Off));
        assert!(view.label(TOP_RIGHT).is_some());
        view.select(None);
        // Edges always have one, with a third line if they tap.
        let top = Spot::Edge(Edge::Top);
        let without = view.label(top).unwrap().0.h;
        view.config.set_tap(None, top, Some(TapAction::Mute));
        assert!(view.label(top).unwrap().0.h > without);
    }

    #[test]
    fn windows_action_says_what_it_does() {
        let mut settings = Config::default().top;
        settings.action = Action::Windows;
        assert_eq!(hint(Edge::Top, &settings), "Right for next window");
        assert_eq!(hint(Edge::Left, &settings), "Up for next window");
        settings.reversed = true;
        assert_eq!(hint(Edge::Top, &settings), "Left for next window");
    }

    #[test]
    fn a_corner_opens_the_tap_page_and_an_edge_the_page_from_before() {
        let mut view = view();
        assert_eq!(view.page(), Page::Slide);
        view.select_spot(TOP_RIGHT);
        assert_eq!(view.page(), Page::Tap);
        view.select_spot(Spot::Edge(Edge::Bottom));
        assert_eq!(view.page(), Page::Slide);
        view.open_page(Page::Tap);
        view.select_spot(Spot::Edge(Edge::Right));
        assert_eq!(view.page(), Page::Tap);
        view.select_spot(TOP_RIGHT);
        view.select_spot(LEFT);
        assert_eq!(view.page(), Page::Tap);
    }

    #[test]
    fn leaving_a_page_or_a_spot_ends_a_recording() {
        let mut view = view();
        view.capturing = Some(Id::Forward);
        view.open_page(Page::Tap);
        assert_eq!(view.capturing, None);
        view.capturing = Some(Id::TapKeys);
        view.select_spot(TOP_RIGHT);
        assert_eq!(view.capturing, None);
    }

    #[test]
    fn a_recorded_shortcut_goes_to_the_tap_of_the_spot_and_program() {
        let mut view = view_with(programs(2));
        view.select(Some(1));
        view.select_spot(BOTTOM_LEFT);
        view.choose_tap(Tile::Shortcut);
        assert_eq!(view.tap(), pressing("Ctrl+Tab"));
        view.record(Id::TapKeys, shortcut("Ctrl+W"));
        assert_eq!(
            view.config.apps[1].tap(BOTTOM_LEFT),
            Some(&pressing("Ctrl+W"))
        );
        assert_eq!(view.config.apps[0].tap(BOTTOM_LEFT), None);
        assert_eq!(view.config.tap(BOTTOM_LEFT), &TapAction::Off);
        // Choosing the tile again keeps the keys.
        view.choose_tap(Tile::Shortcut);
        assert_eq!(view.tap(), pressing("Ctrl+W"));

        // Without a program, it is the normal setup.
        view.select(None);
        let top = Spot::Edge(Edge::Top);
        view.select_spot(top);
        view.record(Id::TapKeys, shortcut("Alt+Left"));
        assert_eq!(view.config.tap(top), &pressing("Alt+Left"));
        // The fields of the Slide page still go to the edge.
        view.record(Id::Back, shortcut("Win+D"));
        assert_eq!(view.config.top.back, Some(shortcut("Win+D")));
        assert_eq!(view.config.tap(top), &pressing("Alt+Left"));
    }

    #[test]
    fn undo_is_about_the_open_page() {
        let mut view = view_with(programs(1));
        view.config.set_tap(None, LEFT, Some(TapAction::Next));
        view.select(Some(0));
        view.set(change(Action::Zoom));
        view.open_page(Page::Tap);
        // A program can turn off a tap of the normal setup.
        view.choose_tap(Tile::Off);
        assert_eq!(view.tap(), TapAction::Off);
        assert_eq!(view.config.apps[0].tap(LEFT), Some(&TapAction::Off));
        view.undo();
        assert_eq!(view.config.apps[0].tap(LEFT), None);
        assert_eq!(view.tap(), TapAction::Next);
        assert_eq!(view.config.apps[0].left.action, Some(Action::Zoom));

        view.choose_tap(Tile::Mute);
        view.open_page(Page::Slide);
        view.undo();
        assert_eq!(view.config.apps[0].left, EdgeChange::default());
        assert_eq!(view.config.apps[0].tap(LEFT), Some(&TapAction::Mute));
    }

    #[test]
    fn the_defaults_are_among_the_choices() {
        let view = view();
        let controls = view.controls().into_iter().map(|(id, _)| id);
        let chosen =
            controls.filter(|&id| same_group(id, Id::Direction(false)) && view.is_chosen(id));
        assert_eq!(chosen.count(), 1);
    }

    #[test]
    fn every_choice_is_allowed_in_the_file() {
        for width in 3..=30 {
            let mut config = Config::default();
            config.left.width_mm = f64::from(width);
            assert_eq!(config.left.check("left"), Ok(()), "{width} mm");
        }
        for app in [None, Some(0)] {
            for spot in SPOTS {
                for tile in Tile::ALL {
                    let mut view = view_with(programs(1));
                    view.select(app);
                    view.select_spot(spot);
                    view.choose_tap(tile);
                    assert!(view.is_chosen(Id::Tap(tile)));
                    assert_eq!(view.config.round_trip(), Ok(view.config.clone()));
                }
            }
        }
    }

    #[test]
    fn corner_marks_persist_across_tabs_and_reload_updates_the_preview() {
        let mut view = view();
        view.replace(programs(1));
        view.select(Some(0));
        view.select_spot(TOP_RIGHT);
        view.gesture = Gesture::Hold;
        view.choose_tap(Tile::Previous);
        view.gesture = Gesture::Tap;
        assert!(view.changes_tap(TOP_RIGHT));
        assert!(!view.is_changed());
        let before = view.pad.spot_box(Corner::TopRight);
        let mut config = view.config.clone();
        config.corner_widths[1] = 30;
        view.replace(config);
        assert!(view.pad.spot_box(Corner::TopRight).w > before.w);
    }

    #[test]
    fn corner_bindings_are_independent_and_double_tap_can_be_disabled() {
        let mut view = view();
        view.select_spot(TOP_RIGHT);
        view.choose_tap(Tile::PlayPause);
        view.gesture = Gesture::DoubleTap;
        view.choose_tap(Tile::SeekBackward);
        assert!(view.step_slider(true));
        view.change_corner(None);
        assert!(!view.config.enabled(TOP_RIGHT, Gesture::DoubleTap));
        view.change_corner(None);
        assert_eq!(view.tap(), TapAction::SeekBackward(11));
        view.gesture = Gesture::Hold;
        view.choose_tap(Tile::Previous);
        view.change_corner(Some(true));
        assert_eq!(view.config.corner_widths, [12, 13, 12, 12]);
        assert_eq!(view.tap(), TapAction::Previous);
        view.gesture = Gesture::Tap;
        assert_eq!(view.tap(), TapAction::PlayPause);
    }

    #[test]
    fn hold_slider_changes_only_the_selected_corner() {
        let mut view = view();
        view.select_spot(TOP_RIGHT);
        view.gesture = Gesture::Hold;
        view.choose_tap(Tile::SeekForward);
        view.focus = Id::HoldTime;
        let slider = view.place(Id::HoldTime).unwrap();
        view.begin_drag(slider.x);
        assert_eq!(view.end_drag(), Some(true));
        assert_eq!(view.config.hold_tenths, [30, 5, 30, 30]);
        assert!(!view.step_slider(false));
        assert!(view.step_slider(true));
        assert_eq!(view.config.hold_tenths[1], 6);
        assert_eq!(view.seek_seconds(), Some(10));
        assert_eq!(view.config.corner_widths, [12; 4]);
    }

    #[test]
    fn corner_width_slider_is_independent_of_seek_time() {
        let mut view = view();
        view.select_spot(TOP_RIGHT);
        view.config.set_binding(
            None,
            TOP_RIGHT,
            Gesture::Tap,
            Some(TapAction::SeekForward(15)),
        );
        view.focus = Id::CornerWidth;
        let slider = view.place(Id::CornerWidth).unwrap();
        view.begin_drag(slider.x);
        assert_eq!(view.config.corner_widths[1], 6);
        view.drag_to(slider.x + slider.w);
        assert_eq!(view.end_drag(), Some(true));
        assert_eq!(view.config.corner_widths, [12, 30, 12, 12]);
        assert!(view.step_slider(false));
        assert_eq!(view.config.corner_widths[1], 29);
        assert_eq!(view.seek_seconds(), Some(15));
    }

    #[test]
    fn corner_seek_slider_covers_one_to_sixty_seconds() {
        let mut view = view();
        view.select_spot(TOP_RIGHT);
        view.choose_tap(Tile::SeekForward);
        assert_eq!(view.tap(), TapAction::SeekForward(10));
        assert!(view.place(Id::Gesture(Gesture::DoubleTap)).is_some());
        let slider = view.place(Id::Width).unwrap();
        view.begin_drag(slider.x);
        assert_eq!(view.tap(), TapAction::SeekForward(1));
        view.drag_to(slider.x + slider.w);
        assert_eq!(view.end_drag(), Some(true));
        assert_eq!(view.tap(), TapAction::SeekForward(60));
        assert!(!view.step_slider(true));
        assert!(view.step_slider(false));
        assert_eq!(view.tap(), TapAction::SeekForward(59));
        view.select_spot(BOTTOM_LEFT);
        assert_eq!(view.tap(), TapAction::Off);
    }

    #[test]
    fn the_slider_covers_every_width() {
        let view = view();
        let place = view.place(Id::Width).unwrap();
        assert_eq!(view.width_at(place.x - 50.0), 3.0);
        assert_eq!(view.width_at(place.x + place.w + 50.0), 30.0);
        for mm in 3..=30 {
            let x = view.knob(f64::from(mm)).0;
            assert_eq!(view.width_at(x), f64::from(mm));
        }
    }

    #[test]
    fn arrow_keys_go_to_the_next_whole_width() {
        let mut view = view();
        for (width, down, up) in [
            (8.0, 7.0, 9.0),
            (8.5, 8.0, 9.0),
            (3.0, 3.0, 4.0),
            (30.0, 29.0, 30.0),
        ] {
            view.config.left.width_mm = width;
            assert_eq!((view.next_width(false), view.next_width(true)), (down, up));
        }
    }

    #[test]
    fn arrow_keys_leave_a_hidden_slider_alone() {
        let mut view = view();
        view.focus = Id::Width;
        view.config.left.action = Action::Off;
        assert!(view.place(Id::Width).is_none());
        assert_eq!(view.next_choice(true, false), Id::Width);
        assert_eq!(view.next_choice(false, false), Id::Width);
        // The Tap page has no slider.
        view.config.left.action = Action::Volume;
        view.open_page(Page::Tap);
        assert!(view.place(Id::Width).is_none());
    }

    /// The stops of Tab in order, starting at the first one.
    fn tab_stops(view: &mut View) -> Vec<Id> {
        view.focus = Id::Close;
        let first = view.next_group(false);
        view.focus = first;
        let mut seen = vec![first];
        loop {
            view.focus = view.next_group(false);
            if view.focus == first {
                return seen;
            }
            seen.push(view.focus);
            assert!(seen.len() < 40, "Tab never comes back: {seen:?}");
        }
    }

    #[test]
    fn tab_visits_each_setting_once() {
        let mut view = view();
        for (spot, page) in SPOTS
            .into_iter()
            .flat_map(|spot| [(spot, Page::Slide), (spot, Page::Tap)])
        {
            view.select_spot(spot);
            view.open_page(page);
            let stops = tab_stops(&mut view);
            let kinds: Vec<_> = stops.iter().map(discriminant).collect();
            for (i, kind) in kinds.iter().enumerate() {
                assert!(!kinds[..i].contains(kind), "{stops:?}");
            }
            assert_eq!(stops[0], Id::App(None));
            assert_eq!(stops[1], Id::Add);
            assert_eq!(stops[2], Id::Spot(spot));
            // A corner has no pages to choose from.
            let pages = stops.iter().any(|s| matches!(s, Id::Page(_)));
            assert_eq!(pages, matches!(spot, Spot::Edge(_)));
            if pages {
                assert_eq!(stops[3], Id::Page(page));
            }
            let tile = if view.page() == Page::Tap {
                Id::Tap(Tile::Off)
            } else {
                Id::Action(view.edge().action)
            };
            assert!(stops.contains(&tile), "{spot:?} {page:?} {stops:?}");
            assert_eq!(view.next_group(true), *stops.last().unwrap());
            assert_eq!(*stops.last().unwrap(), Id::Close);
        }

        // Arrow keys go around the pad clockwise.
        view.select_spot(LEFT);
        view.open_page(Page::Slide);
        view.focus = Id::Spot(LEFT);
        let around = [
            Spot::Corner(Corner::TopLeft),
            Spot::Edge(Edge::Top),
            TOP_RIGHT,
            Spot::Edge(Edge::Right),
            Spot::Corner(Corner::BottomRight),
            Spot::Edge(Edge::Bottom),
            BOTTOM_LEFT,
            LEFT,
        ];
        for spot in around {
            let next = view.next_choice(false, false);
            assert_eq!(next, Id::Spot(spot));
            view.focus = next;
        }
        view.focus = Id::Action(Action::Brightness);
        assert_eq!(view.next_choice(false, true), Id::Action(Action::Scroll));
        view.focus = Id::Action(Action::Scroll);
        assert_eq!(view.next_choice(false, true), Id::Action(Action::Windows));
        view.focus = Id::Action(Action::Windows);
        assert_eq!(
            view.next_choice(false, true),
            Id::Action(Action::Brightness)
        );
        view.focus = Id::Action(Action::Brightness);
        assert_eq!(view.next_choice(true, true), Id::Action(Action::Windows));
        assert_eq!(view.next_choice(true, false), Id::Action(Action::Volume));
        view.focus = Id::Page(Page::Slide);
        assert_eq!(view.next_choice(false, false), Id::Page(Page::Tap));

        view.open_page(Page::Tap);
        for (from, to) in [
            (Tile::Mute, Tile::Previous),
            (Tile::Previous, Tile::Mute),
            (Tile::PlayPause, Tile::Shortcut),
            (Tile::Next, Tile::Off),
        ] {
            view.focus = Id::Tap(from);
            assert_eq!(view.next_choice(false, true), Id::Tap(to), "{from:?}");
            assert_eq!(view.next_choice(true, true), Id::Tap(to), "{from:?}");
        }
        assert!(!tab_stops(&mut view).contains(&Id::TapKeys));
        view.choose_tap(Tile::Shortcut);
        assert!(tab_stops(&mut view).contains(&Id::TapKeys));
    }

    #[test]
    fn tab_reaches_the_controls_of_a_program() {
        let mut config = programs(12);
        config.apps[2].gestures = false;
        let mut view = view_with(config);
        view.select(Some(2));
        let plain = tab_stops(&mut view);
        // Nothing is changed, so there is nothing to undo.
        assert!(!plain.contains(&Id::Undo));
        assert!(plain.contains(&Id::Gestures) && plain.contains(&Id::More));
        assert!(plain.contains(&Id::Add));

        view.set(change(Action::Zoom));
        let stops = tab_stops(&mut view);
        let at = |id| stops.iter().position(|&s| s == id).unwrap();
        // The row first, then the edges, then Undo and the switch, then the rest.
        assert!(at(Id::App(Some(2))) < at(Id::More) && at(Id::More) < at(Id::Add));
        assert!(at(Id::Add) < at(Id::Spot(LEFT)));
        assert!(at(Id::Spot(LEFT)) < at(Id::Page(Page::Slide)));
        assert!(at(Id::Page(Page::Slide)) < at(Id::Undo));
        assert_eq!(at(Id::Undo) + 1, at(Id::Gestures));
        let actions = stops
            .iter()
            .position(|s| matches!(s, Id::Action(_)))
            .unwrap();
        assert!(at(Id::Gestures) < actions);
        // A set of choices is one stop. Arrow keys move through the row.
        assert_eq!(stops.iter().filter(|s| matches!(s, Id::App(_))).count(), 1);
        view.focus = Id::App(Some(2));
        let next = view.next_choice(false, false);
        assert!(matches!(next, Id::App(Some(i)) if i != 2));

        // The change is on the Slide page, so the Tap page has nothing to undo.
        view.open_page(Page::Tap);
        assert!(!tab_stops(&mut view).contains(&Id::Undo));
        view.choose_tap(Tile::Mute);
        let stops = tab_stops(&mut view);
        let at = |id| stops.iter().position(|&s| s == id).unwrap();
        assert!(at(Id::Page(Page::Tap)) < at(Id::Undo));
        assert_eq!(at(Id::Undo) + 1, at(Id::Gestures));
        assert!(at(Id::Gestures) < at(Id::Tap(Tile::Mute)));

        // Neither control exists while the general settings are open.
        view.general = true;
        let stops = tab_stops(&mut view);
        assert!(!stops.contains(&Id::Undo) && !stops.contains(&Id::Gestures));
        assert!(!stops.iter().any(|s| matches!(s, Id::Action(_))));
    }

    #[test]
    fn the_row_fits_every_number_of_programs() {
        for count in [0, 1, 4, 12] {
            for app in std::iter::once(None).chain((0..count).map(Some)) {
                let mut view = view_with(programs(count));
                view.select(app);
                let row = view.row();
                let mut places: Vec<_> = row.shown.iter().map(|&(_, r)| r).collect();
                places.extend(row.more.map(|(r, _)| r));
                places.push(row.add);
                let at = format!("{count} programs, {app:?}");
                for r in &places {
                    assert!(r.x >= 142.0 && r.x + r.w <= 622.0, "{at}: {r:?}");
                    assert_eq!((r.y, r.h), (11.0, 30.0), "{at}");
                }
                for pair in places.windows(2) {
                    assert!(
                        pair[0].x + pair[0].w + 4.0 <= pair[1].x + 0.01,
                        "{at}: {pair:?}"
                    );
                }
                assert!(row.shown[0].0.is_none());
                assert_eq!(places[0].w, 40.0, "{at}");
                assert!(row.shown.iter().any(|&(shown, _)| shown == app), "{at}");
                let shown = row.shown.iter().filter(|(a, _)| a.is_some()).count();
                let left_out = view.left_out();
                assert_eq!(shown + left_out.len(), count, "{at}");
                assert_eq!(row.more.map_or(0, |(_, left)| left), left_out.len(), "{at}");
                assert_eq!(row.more.is_some(), !left_out.is_empty(), "{at}");
                for (shown, r) in row.shown.iter().filter(|(shown, _)| shown.is_some()) {
                    assert!((*shown == app) == (r.w > 30.0), "{at}: {shown:?} {r:?}");
                    assert!(r.w <= 180.0);
                }
            }
        }
    }

    #[test]
    fn the_programs_that_leave_the_row_are_the_last_ones() {
        let mut view = view_with(programs(12));
        view.select(Some(1));
        let left_out = view.left_out();
        assert!(!left_out.is_empty() && !left_out.contains(&1) && !left_out.contains(&0));
        assert_eq!(left_out.last(), Some(&11));
        // Choosing one that is left out brings it into the row.
        view.select(Some(11));
        assert!(!view.left_out().contains(&11));
        assert!(view.place(Id::App(Some(11))).is_some());
        assert_eq!(view.place(Id::App(Some(1))).unwrap().w, 30.0);
    }

    #[test]
    fn a_program_is_named_by_its_product_or_its_file() {
        let name = |program: &str, product: Option<&str>| {
            display_name(&App::new(program.into(), product.map(String::from)))
        };
        assert_eq!(
            name("ps.exe", Some("Adobe Photoshop 2026")),
            "Adobe Photoshop"
        );
        assert_eq!(name("Game.EXE", None), "Game");
        assert_eq!(name("tool", None), "tool");
        assert_eq!(name("a.exe", Some("")), "a");
        assert_eq!(name("a.exe", Some("2026")), "2026");
        let mut word = App::new("winword.exe".into(), Some("Microsoft Office".into()));
        word.name = Some("Microsoft Word".into());
        assert_eq!(display_name(&word), "Microsoft Word");
        word.name = Some(" ".into());
        assert_eq!(display_name(&word), "Microsoft Office");
    }

    #[test]
    fn a_long_name_gets_a_button_of_at_most_180() {
        let mut config = programs(2);
        config.apps[0].product =
            Some("A very long product name that cannot fit in the row at all".into());
        let mut view = view_with(config);
        view.select(Some(0));
        let place = view.place(Id::App(Some(0))).unwrap();
        assert_eq!(place.w, 180.0);
        // Its name shows in full when it is pointed at.
        view.hover = Some(Id::App(Some(0)));
        assert!(view.tooltip().is_some());
        // A name that fits needs no box while the program is selected.
        view.select(Some(1));
        view.hover = Some(Id::App(Some(1)));
        assert!(view.tooltip().is_none());
        view.hover = Some(Id::App(Some(0)));
        assert!(view.tooltip().is_some());

        let mut config = programs(1);
        config.apps[0].name = Some("long ".repeat(60));
        let mut view = view_with(config);
        view.hover = Some(Id::App(Some(0)));
        let (place, _) = view.tooltip().unwrap();
        assert!(place.x >= 0.0 && place.x + place.w <= WIDTH, "{place:?}");
    }

    #[test]
    fn a_change_in_a_program_leaves_the_normal_setup_alone() {
        let mut view = view_with(programs(2));
        view.select_spot(Spot::Edge(Edge::Bottom));
        let normal = view.config.clone();
        view.select(Some(1));
        view.set(change(Action::Zoom));
        view.set(width(20.0));
        assert_eq!(view.config.bottom, normal.bottom);
        assert_eq!(view.edge().action, Action::Zoom);
        assert_eq!(view.edge().width_mm, 20.0);
        assert_eq!(view.edge().sensitivity, normal.bottom.sensitivity);
        assert_eq!(view.config.apps[0], normal.apps[0]);
        assert_eq!(view.config.apps[1].bottom.action, Some(Action::Zoom));
        assert_eq!(view.config.apps[1].left, EdgeChange::default());

        // Another edge is not changed, and a later change of the normal width reaches it.
        view.select_spot(LEFT);
        assert_eq!(view.edge(), normal.left);
        view.select_spot(Spot::Edge(Edge::Bottom));
        view.config.bottom.sensitivity = 2.0;
        assert_eq!(view.edge().sensitivity, 2.0);

        view.undo();
        assert_eq!(view.edge(), view.config.bottom);
        assert_eq!(view.config.apps[1].bottom, EdgeChange::default());
        // Undo changes only the selected edge of the selected program.
        view.set(change(Action::Zoom));
        view.select_spot(Spot::Edge(Edge::Right));
        view.set(change(Action::Track));
        view.select_spot(Spot::Edge(Edge::Bottom));
        view.undo();
        assert_eq!(view.config.apps[1].right.action, Some(Action::Track));
        assert_eq!(view.config.apps[1].bottom, EdgeChange::default());

        // Without a program, a change is the normal setup.
        view.select(None);
        view.set(change(Action::Scroll));
        assert_eq!(view.config.bottom.action, Action::Scroll);
        view.undo();
        assert_eq!(view.config.bottom.action, Action::Scroll);
    }

    #[test]
    fn a_drag_that_ends_where_it_began_changes_nothing() {
        let mut view = view_with(programs(2));
        view.select(Some(1));
        let before = view.config.clone();
        let start = view.knob(8.0).0;
        view.begin_drag(start);
        assert!(view.is_dragging());
        view.drag_to(view.knob(20.0).0);
        assert_eq!(view.edge().width_mm, 20.0);
        assert_eq!(view.config.left.width_mm, 8.0);
        assert_eq!(view.config.apps[1].left.width_mm, Some(20.0));
        view.drag_to(start);
        assert_eq!(view.end_drag(), Some(false));
        assert!(!view.is_dragging());
        assert_eq!(view.config, before);

        // A drag that moved is saved, and a drag that is over is over.
        view.begin_drag(start);
        view.drag_to(view.knob(20.0).0);
        assert_eq!(view.end_drag(), Some(true));
        assert_eq!(view.config.apps[1].left.width_mm, Some(20.0));
        assert_eq!(view.end_drag(), None);

        // The same for the normal setup.
        view.select(None);
        let before = view.config.clone();
        view.begin_drag(start);
        view.drag_to(view.knob(12.0).0);
        assert_eq!(view.config.left.width_mm, 12.0);
        view.drag_to(start);
        assert_eq!(view.end_drag(), Some(false));
        assert_eq!(view.config, before);
    }

    #[test]
    fn a_drag_stays_with_the_program_and_edge_where_it_began() {
        let mut view = view_with(programs(2));
        view.select(Some(1));
        view.begin_drag(view.knob(8.0).0);
        view.select(Some(0));
        view.select_spot(TOP_RIGHT);
        view.drag_to(view.knob(25.0).0);
        assert_eq!(view.end_drag(), Some(true));
        assert_eq!(view.config.apps[1].left.width_mm, Some(25.0));
        assert_eq!(
            view.config.apps[0],
            App::new("program0.exe".into(), Some("Program number 0".into()))
        );
        assert_eq!(view.config.right.width_mm, 8.0);
    }

    #[test]
    fn selecting_a_program_ends_a_recording_and_closes_the_general_settings() {
        let mut view = view_with(programs(2));
        view.general = true;
        view.capturing = Some(Id::Forward);
        view.select(Some(1));
        assert_eq!(
            (view.app, view.general, view.capturing),
            (Some(1), false, None)
        );
        view.general = true;
        view.select(None);
        assert!(!view.general);
        // A program that does not exist is not selected.
        view.select(Some(5));
        assert_eq!(view.app, None);
    }

    #[test]
    fn a_reload_finds_the_selected_program_again() {
        let mut view = view_with(programs(3));
        view.select(Some(2));
        view.capturing = Some(Id::Back);
        let mut config = view.config.clone();
        config.apps.remove(0);
        config.left.width_mm = 9.0;
        view.replace(config);
        assert_eq!(view.app, Some(1));
        assert_eq!(view.config.apps[1].program, "program2.exe");
        assert_eq!(view.capturing, Some(Id::Back));
        assert_eq!(view.edge().width_mm, 9.0);

        // The same file name with another product is another program.
        let mut config = view.config.clone();
        config.apps[1].product = Some("Another product".into());
        view.replace(config);
        assert_eq!(view.app, None);
        assert_eq!(view.capturing, None);

        // The file name is not enough, and neither is a missing program.
        view.select(Some(0));
        let mut config = view.config.clone();
        config.apps.clear();
        view.replace(config);
        assert_eq!(view.app, None);
        assert_eq!(view.row().shown.len(), 1);
        assert!(
            view.controls()
                .iter()
                .all(|(id, _)| !matches!(id, Id::App(Some(_))))
        );
    }

    #[test]
    fn programs_are_added_and_removed() {
        let mut view = view_with(programs(2));
        view.add_app(App::new("new.exe".into(), None));
        assert_eq!((view.app, view.config.apps.len()), (Some(2), 3));
        assert!(view.place(Id::App(Some(2))).is_some());
        let gone = view.remove_app().unwrap();
        assert_eq!(gone.program, "new.exe");
        assert_eq!((view.app, view.config.apps.len()), (None, 2));
        assert!(view.remove_app().is_none());
        view.select(Some(0));
        view.remove_app();
        assert_eq!(view.config.apps[0].program, "program1.exe");
    }

    #[test]
    fn icons_load_once_for_each_program() {
        let mut view = view_with(programs(2));
        let mut asked = Vec::new();
        let mut load = |view: &mut View| {
            view.load_icons(|app| {
                asked.push(app.program.clone());
                Some(Canvas::new(64, 64))
            })
        };
        load(&mut view);
        load(&mut view);
        view.add_app(App::new("new.exe".into(), None));
        load(&mut view);
        // A reload keeps the icons of the programs that stay.
        let config = view.config.clone();
        view.replace(config);
        load(&mut view);
        assert_eq!(asked, ["program0.exe", "program1.exe", "new.exe"]);
    }

    #[test]
    fn a_picture_with_kept_parts_is_the_same_as_a_new_one() {
        let finger = |x, y| Contact { id: 0, x, y };
        for (light, scale) in [(false, 1.0), (true, 1.5)] {
            let mut view = view();
            view.light = light;
            let mut check = |change: &dyn Fn(&mut View)| {
                change(&mut view);
                let kept = view.draw(scale).unwrap().pixels().to_vec();
                view.restyled();
                assert!(view.draw(scale).unwrap().pixels() == kept);
            };
            check(&|_| {});
            check(&|view| {
                view.touch((117.0, 72.0), &[finger(60.0, 30.0)]);
                view.step(0.016, true);
            });
            check(&|view| {
                view.hover = Some(Id::General);
                view.changed();
            });
            check(&|view| {
                view.touch((117.0, 72.0), &[finger(4.0, 36.0)]);
                while view.step(0.016, true) {}
                assert!(view.pad.is_lit(Edge::Left));
            });
            // Two wide bars that overlap, in the middle of the movement and after it.
            check(&|view| {
                view.config.left.width_mm = 30.0;
                view.config.bottom.width_mm = 30.0;
                view.changed();
                view.step(0.016, true);
            });
            check(&|view| while view.step(0.016, true) {});
            check(&|view| {
                view.touch((117.0, 72.0), &[]);
                while view.step(0.016, true) {}
            });
        }
    }

    #[test]
    fn a_resting_finger_lights_an_edge_that_is_switched_on() {
        let mut view = view();
        view.touch(
            (117.0, 72.0),
            &[Contact {
                id: 0,
                x: 4.0,
                y: 36.0,
            }],
        );
        while view.step(0.016, true) {}
        for (action, lit) in [(Action::Off, false), (Action::Volume, true)] {
            view.config.left.action = action;
            view.changed();
            // The finger rests, so no report starts the frames.
            if view.needs_frames() {
                while view.step(0.016, true) {}
            }
            assert_eq!(view.pad.is_lit(Edge::Left), lit);
        }
    }

    #[test]
    fn a_bitmap_without_memory_is_not_kept() {
        let mut view = view();
        // Windows refuses a bitmap without a size, like one it has no memory for.
        assert!(view.draw(0.0).is_none());
        assert!(view.empty.is_none() && view.still.is_none() && view.frame.is_none());
        assert!(view.draw(1.0).is_some());
    }

    /// Windows in many states, each with a name and a scale.
    fn examples() -> Vec<(&'static str, View, f32)> {
        crate::fonts::add();
        let press = |view: &mut View, x, y| {
            view.touch((117.0, 72.0), &[Contact { id: 0, x, y }]);
            while view.step(0.016, true) {}
        };
        let light = |dark: bool| {
            let mut view = view();
            view.light = !dark;
            view
        };
        let idle = light(true);
        let mut dots = light(true);
        press(&mut dots, 55.0, 34.0);
        let mut strip = light(true);
        strip.spot = Spot::Edge(Edge::Right);
        press(&mut strip, 113.0, 30.0);
        let mut bright = light(false);
        bright.general = true;
        press(&mut bright, 40.0, 40.0);
        let mut keys = light(false);
        keys.spot = Spot::Edge(Edge::Bottom);
        keys.config.right.action = Action::Off;
        keys.config.bottom = EdgeSettings {
            action: Action::Shortcuts,
            forward: "Ctrl+Tab".to_string().try_into().ok(),
            back: "Ctrl+Shift+Tab".to_string().try_into().ok(),
            ..keys.config.bottom.clone()
        };
        keys.capturing = Some(Id::Forward);
        keys.show_focus = true;
        keys.focus = Id::Width;
        keys.problem = Some("The settings file was edited and has a mistake.".into());
        press(&mut keys, 60.0, 68.0);
        let mut widths = light(true);
        widths.spot = Spot::Edge(Edge::Right);
        widths.config.left.width_mm = 3.0;
        widths.config.right.width_mm = 24.0;
        widths.config.right.action = Action::Track;
        widths.config.bottom.action = Action::Scroll;
        widths.config.bottom.reversed = true;
        while widths.step(0.016, true) {}
        let mut off = light(false);
        off.config.left.action = Action::Off;
        let mut wide = light(true);
        wide.spot = Spot::Edge(Edge::Bottom);
        wide.config.right.width_mm = 23.0;
        wide.config.bottom.width_mm = 23.0;
        wide.config.top.action = Action::Track;
        while wide.step(0.016, true) {}

        // Programs, with the icons of programs that Windows has.
        let windows = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let program = |file: &str, name: &str| {
            let product = "Microsoft® Windows® Operating System";
            let file_name = file.rsplit('/').next().unwrap();
            let mut app = App::new(file_name.into(), Some(product.into()));
            app.name = Some(name.into());
            (app, windows.join(file))
        };
        let programs = [
            program("explorer.exe", "File Explorer"),
            program("notepad.exe", "Notepad"),
            program("System32/mmc.exe", "Microsoft Management Console"),
            program("System32/cmd.exe", "Command Prompt"),
            program("System32/charmap.exe", "Character Map"),
            program("System32/taskmgr.exe", "Task Manager"),
            program("System32/control.exe", "Control Panel"),
            program("System32/dxdiag.exe", "DirectX Diagnostic Tool"),
            program("System32/eudcedit.exe", "Private Character Editor"),
            program("System32/odbcad32.exe", "ODBC Data Sources"),
            program("System32/magnify.exe", "Magnifier"),
            program("System32/osk.exe", "On-Screen Keyboard"),
        ];
        let with_programs = |count: usize, dark: bool| {
            let mut config = Config::default();
            config.apps = programs[..count]
                .iter()
                .map(|(app, _)| app.clone())
                .collect();
            let mut view = View::new(config, (117.0, 72.0), !dark);
            view.load_icons(|app| {
                let path = programs.iter().find(|(a, _)| a.program == app.program);
                super::super::programs::extract(&path.unwrap().1)
            });
            view
        };
        let mut app = with_programs(4, true);
        app.select(Some(1));
        app.spot = Spot::Edge(Edge::Bottom);
        app.set(change(Action::Zoom));
        app.hover = Some(Id::App(Some(2)));
        while app.step(0.016, true) {}
        let mut same = with_programs(4, false);
        same.select(Some(0));
        same.spot = Spot::Edge(Edge::Right);
        while same.step(0.016, true) {}
        let mut gestures_off = with_programs(4, true);
        gestures_off.select(Some(3));
        gestures_off.config.apps[3].gestures = false;
        gestures_off.config.apps[3].left = change(Action::Track);
        gestures_off.problem = Some("The settings were not saved: Access is denied.".into());
        while gestures_off.step(0.016, true) {}
        let mut many = with_programs(12, true);
        many.select(Some(7));
        many.spot = Spot::Edge(Edge::Top);
        many.set(change(Action::Scroll));
        many.set(width(20.0));
        while many.step(0.016, true) {}
        let mut many_light = with_programs(12, false);
        many_light.select(Some(0));
        many_light.config.apps[0].product = Some("A very long product name that cannot fit".into());
        many_light.refresh();
        many_light.show_focus = true;
        many_light.focus = Id::App(Some(0));
        while many_light.step(0.016, true) {}
        let mut tap = light(true);
        tap.config.set_tap(None, LEFT, Some(TapAction::Mute));
        tap.open_page(Page::Tap);
        press(&mut tap, 3.0, 36.0);
        press(&mut tap, 3.0, 36.0);
        let mut corner = light(false);
        corner
            .config
            .set_tap(None, TOP_RIGHT, Some(TapAction::PlayPause));
        for (spot, action) in [
            (LEFT, TapAction::Mute),
            (Spot::Edge(Edge::Top), TapAction::Next),
            (Spot::Edge(Edge::Right), TapAction::Previous),
            (Spot::Edge(Edge::Bottom), TapAction::PlayPause),
            (Spot::Corner(Corner::TopLeft), pressing("Ctrl+W")),
            (Spot::Corner(Corner::BottomRight), TapAction::Mute),
            (BOTTOM_LEFT, TapAction::Next),
        ] {
            corner.config.set_tap(None, spot, Some(action));
        }
        corner.select_spot(TOP_RIGHT);
        while corner.step(0.016, true) {}
        let mut tap_app = with_programs(4, true);
        tap_app.select(Some(1));
        tap_app.select_spot(BOTTOM_LEFT);
        tap_app.choose_tap(Tile::Shortcut);
        tap_app.record(Id::TapKeys, shortcut("Ctrl+Shift+Tab"));
        while tap_app.step(0.016, true) {}
        let mut tap_off = light(true);
        tap_off.select_spot(Spot::Corner(Corner::TopLeft));
        tap_off.hover = Some(Id::Tap(Tile::Mute));
        let mut windows_dark = light(true);
        windows_dark.spot = Spot::Edge(Edge::Top);
        windows_dark.config.top.action = Action::Windows;
        while windows_dark.step(0.016, true) {}
        let mut windows_light = light(false);
        windows_light.spot = Spot::Edge(Edge::Top);
        windows_light.config.top.action = Action::Windows;
        while windows_light.step(0.016, true) {}
        vec![
            ("window-widths", widths, 1.0),
            ("window-off", off, 1.0),
            ("window-wide", wide, 1.0),
            ("window-idle", idle, 1.0),
            ("window-dots", dots, 1.5),
            ("window-strip", strip, 1.0),
            ("window-general", bright, 1.0),
            ("window-keys", keys, 1.0),
            ("window-app", app, 1.0),
            ("window-app-same", same, 1.0),
            ("window-app-off", gestures_off, 1.0),
            ("window-many", many, 1.0),
            ("window-many-light", many_light, 1.5),
            ("window-tap", tap, 1.0),
            ("window-corner", corner, 1.0),
            ("window-tap-app", tap_app, 1.0),
            ("window-tap-off", tap_off, 1.0),
            ("window-windows-dark", windows_dark, 1.0),
            ("window-windows-light", windows_light, 1.0),
        ]
    }

    /// Writes pictures to `target/preview` for a person to look at.
    #[test]
    #[ignore = "writes files"]
    fn preview() {
        for (name, mut view, scale) in examples() {
            view.draw(scale).unwrap().save_preview(name);
        }
    }

    /// Prints how long a window takes to draw. Run it with
    /// `cargo test --release drawing_speed -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures the drawing for some seconds"]
    fn drawing_speed() {
        for (name, mut view, scale) in examples() {
            let begin = std::time::Instant::now();
            view.draw(scale);
            let first = begin.elapsed();
            let begin = std::time::Instant::now();
            for _ in 0..20 {
                view.changed();
                view.draw(scale);
            }
            println!("{name}: first {first:?}, then {:?}", begin.elapsed() / 20);
        }
    }
}
