//! The look of the settings window: where each control is and how it is drawn.
//! Sizes are in pixels at 100% scaling.

use std::mem::discriminant;

use windows::core::{PCWSTR, w};

use super::icons::{self, Icon};
use super::pad::{EDGES, Pad, PadColors, Widths};
use crate::canvas::{Align, Canvas, Point, Rect, Style};
use crate::config::{Action, Config, EdgeSettings, Screen};
use crate::gesture::{Contact, Edge};

pub const WIDTH: f32 = 720.0;
pub const HEIGHT: f32 = 600.0;
/// Transparent space around the window for its shadow.
pub const MARGIN: f32 = 24.0;
const CORNER: f32 = 20.0;

const FONT: PCWSTR = w!("Archivo Expanded SemiBold");
const BOLD: PCWSTR = w!("Archivo Expanded ExtraBold");
/// The files for `FONT` and `BOLD`.
pub const FONT_FILES: [&[u8]; 2] = [
    include_bytes!("../../assets/fonts/ArchivoExpanded-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/ArchivoExpanded-ExtraBold.ttf"),
];

const LABEL: Point = (150.0, 44.0);

const SLIDER: Rect = rect(440.0, 456.0, 256.0, 30.0);
const KNOB: f32 = 18.0;
/// The actions are in rows of this many.
const COLUMNS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Id {
    Edge(Edge),
    Action(Action),
    Width,
    /// Whether the direction is reversed.
    Direction(bool),
    Forward,
    Back,
    Screen(Screen),
    Apps,
    LevelBar,
    Startup,
    General,
    Close,
}

pub struct View {
    pub config: Config,
    pub selected: Edge,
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
    /// Everything except the dots, lights and labels, which can move or change
    /// for every frame. `None` after a change.
    still: Option<Canvas>,
    /// The window and the pad without any controls. `None` after a change of
    /// the size, the theme or the touchpad.
    empty: Option<Canvas>,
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

const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

impl View {
    /// `pad` is the size of the touchpad in millimetres.
    pub fn new(config: Config, pad: (f64, f64), light: bool) -> Self {
        let pad = Pad::new(pad, &widths(&config));
        Self {
            config,
            selected: Edge::Left,
            general: false,
            hover: None,
            focus: Id::Edge(Edge::Left),
            show_focus: false,
            capturing: None,
            problem: None,
            light,
            pad,
            still: None,
            empty: None,
        }
    }

    /// Call this after a change to anything except the touches.
    pub fn changed(&mut self) {
        self.still = None;
    }

    /// Call this after a change of the size or the theme.
    pub fn restyled(&mut self) {
        self.empty = None;
        self.changed();
    }

    pub fn touch(&mut self, pad: (f64, f64), contacts: &[Contact]) {
        if !self.pad.is_size(pad.0, pad.1) {
            self.pad = Pad::new(pad, &widths(&self.config));
            self.restyled();
        }
        self.pad.touch(contacts);
    }

    /// Returns whether anything still moves.
    pub fn step(&mut self, seconds: f32, animate: bool) -> bool {
        self.pad.step(&widths(&self.config), seconds, animate)
    }

    /// Whether a change of a width has started a movement.
    pub fn is_resizing(&self) -> bool {
        self.pad.is_resizing(&widths(&self.config))
    }

    pub fn edge(&self) -> &EdgeSettings {
        self.config.edge(self.selected)
    }

    pub fn edge_mut(&mut self) -> &mut EdgeSettings {
        self.config.edge_mut(self.selected)
    }

    pub fn knob(&self, width: f64) -> Point {
        let share = ((width - 3.0) / 27.0).clamp(0.0, 1.0) as f32;
        let x = SLIDER.x + KNOB / 2.0 + share * (SLIDER.w - KNOB);
        (x, SLIDER.y + SLIDER.h / 2.0)
    }

    pub fn width_at(&self, x: f32) -> f64 {
        let share = ((x - SLIDER.x - KNOB / 2.0) / (SLIDER.w - KNOB)).clamp(0.0, 1.0);
        (3.0 + f64::from(share) * 27.0).round()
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
        let mut all: Vec<_> = [Edge::Left, Edge::Top, Edge::Right, Edge::Bottom]
            .map(|edge| (Id::Edge(edge), self.label(edge).0))
            .into();
        if self.general {
            for (i, screen) in SCREENS.into_iter().enumerate() {
                let place = rect(40.0 + i as f32 * 102.0, 455.0, 96.0, 38.0);
                all.push((Id::Screen(screen), place));
            }
            all.push((Id::Apps, rect(380.0, 455.0, 300.0, 38.0)));
            all.push((Id::LevelBar, rect(40.0, 520.0, 300.0, 38.0)));
            all.push((Id::Startup, rect(380.0, 520.0, 300.0, 38.0)));
        } else {
            for (i, action) in Action::ALL.into_iter().enumerate() {
                let x = 24.0 + (i % COLUMNS) as f32 * 100.0;
                let y = 432.0 + (i / COLUMNS) as f32 * 74.0;
                all.push((Id::Action(action), rect(x, y, 92.0, 66.0)));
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
                all.push((keys[0], rect(440.0, 509.0, 256.0, 27.0)));
                all.push((keys[1], rect(440.0, 541.0, 256.0, 27.0)));
            } else if action != Action::Off {
                all.push((Id::Direction(false), rect(440.0, 520.0, 125.0, 38.0)));
                all.push((Id::Direction(true), rect(571.0, 520.0, 125.0, 38.0)));
            }
        }
        all.push((Id::General, rect(636.0, 10.0, 36.0, 32.0)));
        all.push((Id::Close, rect(672.0, 10.0, 36.0, 32.0)));
        all
    }

    /// The place of an edge's label, and the line that leads to it.
    fn label(&self, edge: Edge) -> (Rect, [Point; 3]) {
        let callout = self.pad.callout(edge);
        let (w, h) = LABEL;
        let (mut bend_x, bend_y) = callout.bend;
        let x = if callout.to_right {
            bend_x + 22.0
        } else {
            bend_x - 22.0 - w
        };
        let x = x.clamp(20.0, WIDTH - 20.0 - w);
        let y = (bend_y - 14.0).clamp(48.0, 372.0);
        let text = if callout.to_right { x } else { x + w };
        // A label at the side of the window pushes the bend back.
        let end = if callout.to_right {
            bend_x = bend_x.min(text - 14.0);
            text - 6.0
        } else {
            bend_x = bend_x.max(text + 14.0);
            text + 6.0
        };
        let line = [callout.start, (bend_x, y + 14.0), (end, y + 14.0)];
        (rect(x, y, w, h), line)
    }

    pub fn place(&self, id: Id) -> Option<Rect> {
        let mut controls = self.controls().into_iter();
        controls.find(|(other, _)| *other == id).map(|(_, r)| r)
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Id> {
        let mut controls = self.controls().into_iter();
        let control = controls.find(|&(_, r)| contains(r, x, y));
        control.map(|(id, _)| id).or_else(|| {
            let edge = self.pad.hit((x, y), &widths(&self.config));
            edge.map(Id::Edge)
        })
    }

    fn is_chosen(&self, id: Id) -> bool {
        match id {
            Id::Edge(edge) => self.selected == edge,
            Id::Action(action) => self.edge().action == action,
            Id::Direction(reversed) => self.edge().reversed == reversed,
            Id::General => self.general,
            Id::Screen(screen) => self.config.brightness_screen == screen,
            _ => false,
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

    /// The next choice in the same set. `row` moves to the row of actions below
    /// or above.
    pub fn next_choice(&self, back: bool, row: bool) -> Id {
        let mut choices: Vec<_> = self.controls().into_iter().map(|(id, _)| id).collect();
        choices.retain(|id| same_group(*id, self.focus));
        // An edit of the settings file can hide the control with the focus.
        let Some(now) = choices.iter().position(|id| *id == self.focus) else {
            return self.focus;
        };
        let in_rows = matches!(self.focus, Id::Action(_));
        let step = if row && in_rows { COLUMNS } else { 1 };
        let step = if back { choices.len() - step } else { step };
        choices[(now + step) % choices.len()]
    }

    fn colors(&self) -> &'static Colors {
        if self.light { &LIGHT } else { &DARK }
    }

    pub fn draw(&mut self, scale: f32) -> Canvas {
        let colors = self.colors();
        if self.still.is_none() {
            self.still = Some(self.draw_still(scale));
        }
        let mut canvas = copy(self.still.as_ref().unwrap());
        let widths = widths(&self.config);
        self.pad.draw_moving(
            &mut canvas,
            &widths,
            self.selected,
            scale,
            MARGIN,
            &colors.pad,
        );
        let mut painter = Painter {
            canvas,
            scale,
            colors,
        };
        for edge in EDGES {
            self.draw_label(&mut painter, edge);
        }
        painter.canvas
    }

    fn draw_empty(&mut self, scale: f32) -> Canvas {
        let colors = self.colors();
        let size = |length: f32| ((length + 2.0 * MARGIN) * scale).round() as i32;
        let mut canvas = Canvas::new(size(WIDTH), size(HEIGHT));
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
        p.canvas
    }

    fn draw_still(&mut self, scale: f32) -> Canvas {
        let colors = self.colors();
        if self.empty.is_none() {
            self.empty = Some(self.draw_empty(scale));
        }
        let mut p = Painter {
            canvas: copy(self.empty.as_ref().unwrap()),
            scale,
            colors,
        };
        if let Some(problem) = &self.problem {
            let place = rect(40.0, 406.0, 640.0, 18.0);
            p.text(problem, FONT, 12.0, Align::Center, place, colors.problem);
        }
        let controls = self.controls();
        let mut heading = |text, x, y, h| {
            let place = rect(x, y, 300.0, h);
            p.text(text, BOLD, 13.0, Align::Left, place, colors.text);
        };
        if self.general {
            heading("Brightness changes", 40.0, 430.0, 18.0);
            heading("Gestures are off in", 380.0, 430.0, 18.0);
        } else if self.edge().action != Action::Off {
            let place = rect(440.0, 434.0, 256.0, 18.0);
            p.text("Width", BOLD, 13.0, Align::Left, place, colors.text);
            let value = format!("{} mm", self.edge().width_mm);
            p.text(&value, BOLD, 13.0, Align::Right, place, colors.text);
        }
        if !self.general && self.edge().action == Action::Off {
            for (text, y) in [
                ("This edge works like", 484.0),
                ("the rest of the pad.", 502.0),
            ] {
                let place = rect(440.0, y, 256.0, 18.0);
                p.text(text, FONT, 12.5, Align::Center, place, colors.dim);
            }
        }
        for (id, place) in controls {
            self.draw_control(&mut p, id, place);
            if self.show_focus && self.focus == id {
                let ring = rect(place.x - 3.0, place.y - 3.0, place.w + 6.0, place.h + 6.0);
                p.outline(ring, 13.0, 2.0, colors.text);
            }
        }
        p.canvas
    }

    /// The line from a strip to the name of what it does.
    fn draw_label(&self, p: &mut Painter, edge: Edge) {
        let c = p.colors;
        let (place, line) = self.label(edge);
        let settings = self.config.edge(edge);
        let bright = self.selected == edge || self.hover == Some(Id::Edge(edge));
        let (name, line_color) = if self.pad.is_lit(edge) {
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
        let align = if place.x > x {
            Align::Left
        } else {
            Align::Right
        };
        let above = rect(place.x, place.y + 3.0, place.w, 21.0);
        p.text(action_name(settings.action), BOLD, 17.0, align, above, name);
        let below = rect(place.x, place.y + 24.0, place.w, 16.0);
        p.text(&hint(edge, settings), FONT, 11.5, align, below, c.dim);
    }

    fn draw_control(&self, p: &mut Painter, id: Id, place: Rect) {
        let hover = self.hover == Some(id);
        let edge = self.edge();
        match id {
            // The labels are drawn with the parts that move.
            Id::Edge(_) => {}
            Id::General => p.icon_button(icons::GENERAL, place, self.general, hover),
            Id::Close => p.icon_button(icons::CLOSE, place, false, hover),
            Id::Action(action) => {
                let color = p.button(place, 14.0, self.is_chosen(id), hover);
                let (x, y) = (place.x + 9.0, place.y + 10.0);
                p.icon(action_icon(action), x, y, 21.0, color);
                let name = rect(x, place.y + 41.0, place.w - 11.0, 16.0);
                p.text(action_name(action), BOLD, 11.5, Align::Left, name, color);
            }
            Id::Width => {
                let c = p.colors;
                let knob = self.knob(edge.width_mm);
                let track_y = place.y + (place.h - 6.0) / 2.0;
                let rest = if hover { c.hover } else { c.control };
                p.fill(rect(place.x, track_y, place.w, 6.0), 3.0, rest);
                p.fill(rect(place.x, track_y, knob.0 - place.x, 6.0), 3.0, c.text);
                let r = KNOB / 2.0;
                p.fill(rect(knob.0 - r, knob.1 - r, KNOB, KNOB), r, c.text);
            }
            Id::Direction(reversed) => {
                let chosen = self.is_chosen(id);
                let color = p.button(place, 10.0, chosen, hover);
                let (way, _) = directions(self.selected, reversed);
                let text = if chosen {
                    result(self.selected, edge.action)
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
            Id::Apps => {
                let off = self.config.apps.iter().filter(|app| !app.gestures);
                let apps: Vec<_> = off.map(|app| app.program.as_str()).collect();
                let text = if apps.is_empty() {
                    "No apps".to_string()
                } else {
                    apps.join(", ")
                };
                let color = p.button(place, 10.0, false, hover);
                let inner = rect(place.x + 14.0, place.y, place.w - 48.0, place.h);
                p.text(&text, BOLD, 12.0, Align::Left, inner, color);
                let x = place.x + place.w - 28.0;
                p.icon(icons::MORE, x, place.y + 12.0, 14.0, color);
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
                let color = p.button(place, 10.0, capturing, hover);
                let (way, _) = directions(self.selected, reversed);
                p.icon_and_text(way_icon(way), &text, place, color);
            }
        }
    }
}

fn widths(config: &Config) -> Widths {
    EDGES.map(|edge| {
        let settings = config.edge(edge);
        (settings.action != Action::Off).then_some(settings.width_mm as f32)
    })
}

fn copy(from: &Canvas) -> Canvas {
    let mut canvas = Canvas::new(from.width, from.height);
    canvas.pixels_mut().copy_from_slice(from.pixels());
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

    fn text(&mut self, text: &str, font: PCWSTR, size: f32, align: Align, r: Rect, color: u32) {
        let style = Style {
            font,
            size: size * self.scale,
            align,
            wrap: false,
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
    fn button(&mut self, r: Rect, radius: f32, chosen: bool, hover: bool) -> u32 {
        let c = self.colors;
        let (back, front) = match (chosen, hover) {
            (true, _) => (c.text, c.on_text),
            (false, true) => (c.hover, c.text),
            (false, false) => (c.control, c.dim),
        };
        self.fill(r, radius, back);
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
            wrap: false,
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

    fn view() -> View {
        View::new(Config::default(), (117.0, 72.0), true)
    }

    #[test]
    fn a_click_finds_every_control() {
        let mut view = view();
        view.config.left.action = Action::Shortcuts;
        for general in [false, true] {
            view.general = general;
            for (id, r) in view.controls() {
                assert!(r.x >= 0.0 && r.x + r.w <= WIDTH, "{id:?}");
                assert!(r.y >= 0.0 && r.y + r.h <= HEIGHT, "{id:?}");
                assert_eq!(view.hit(r.x + r.w / 2.0, r.y + r.h / 2.0), Some(id));
            }
        }
    }

    #[test]
    fn labels_do_not_cover_each_other_on_any_pad() {
        for size in [(117.0, 72.0), (160.0, 100.0), (90.0, 60.0), (150.0, 75.0)] {
            let view = View::new(Config::default(), size, true);
            let places = EDGES.map(|edge| view.label(edge).0);
            for (i, a) in places.iter().enumerate() {
                for b in &places[..i] {
                    let apart = a.x + a.w <= b.x
                        || b.x + b.w <= a.x
                        || a.y + a.h <= b.y
                        || b.y + b.h <= a.y;
                    assert!(apart, "{size:?}: {a:?} {b:?}");
                }
            }
        }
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
    }

    #[test]
    fn tab_visits_each_setting_once() {
        let mut view = view();
        let mut seen = Vec::new();
        for _ in 0..6 {
            seen.push(view.focus);
            view.focus = view.next_group(false);
        }
        assert_eq!(view.focus, Id::Edge(Edge::Left));
        assert!(seen.contains(&Id::Action(Action::Volume)));
        assert_eq!(view.next_group(true), Id::Close);
        assert_eq!(view.next_choice(false, true), Id::Edge(Edge::Top));
        view.focus = Id::Action(Action::Brightness);
        assert_eq!(view.next_choice(false, true), Id::Action(Action::Zoom));
        assert_eq!(view.next_choice(true, false), Id::Action(Action::Volume));
    }

    /// Writes pictures to `target/preview` for a person to look at.
    #[test]
    #[ignore = "writes files"]
    fn preview() {
        crate::canvas::add_fonts(&FONT_FILES);
        std::fs::create_dir_all("target/preview").unwrap();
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
        strip.selected = Edge::Right;
        press(&mut strip, 113.0, 30.0);
        let mut bright = light(false);
        bright.general = true;
        press(&mut bright, 40.0, 40.0);
        let mut keys = light(false);
        keys.selected = Edge::Bottom;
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
        widths.selected = Edge::Right;
        widths.config.left.width_mm = 3.0;
        widths.config.right.width_mm = 24.0;
        widths.config.right.action = Action::Track;
        widths.config.bottom.action = Action::Scroll;
        widths.config.bottom.reversed = true;
        while widths.step(0.016, true) {}
        let mut off = light(false);
        off.config.left.action = Action::Off;
        let mut wide = light(true);
        wide.selected = Edge::Bottom;
        wide.config.right.width_mm = 23.0;
        wide.config.bottom.width_mm = 23.0;
        wide.config.top.action = Action::Track;
        while wide.step(0.016, true) {}
        for (name, mut view, scale) in [
            ("window-widths", widths, 1.0),
            ("window-off", off, 1.0),
            ("window-wide", wide, 1.0),
            ("window-idle", idle, 1.0),
            ("window-dots", dots, 1.5),
            ("window-strip", strip, 1.0),
            ("window-general", bright, 1.0),
            ("window-keys", keys, 1.0),
        ] {
            let begin = std::time::Instant::now();
            view.draw(scale);
            let first = begin.elapsed();
            let begin = std::time::Instant::now();
            for _ in 0..20 {
                view.draw(scale);
            }
            println!("{name}: first {first:?}, then {:?}", begin.elapsed() / 20);
            let canvas = view.draw(scale);
            let pixels = canvas.pixels().iter();
            let bytes: Vec<u8> = pixels.flat_map(|p| p.to_le_bytes()).collect();
            let file = format!("{name}-{}x{}.bgra", canvas.width, canvas.height);
            std::fs::write(format!("target/preview/{file}"), bytes).unwrap();
        }
    }
}
