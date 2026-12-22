//! The look of the settings window: where each control is and how it is drawn.
//! Sizes are in pixels at 100% scaling.

use std::mem::discriminant;

use windows::core::{PCWSTR, w};

use crate::canvas::{Align, Canvas, Rect, Style};
use crate::config::{Action, Config, EdgeSettings, Screen};
use crate::gesture::{Contact, Edge};

pub const WIDTH: f32 = 800.0;
pub const HEIGHT: f32 = 552.0;

const FONT: PCWSTR = w!("Segoe UI");
const BOLD: PCWSTR = w!("Segoe UI Semibold");

/// The space for the drawing of the touchpad.
const PAD: Rect = rect(24.0, 24.0, 384.0, 252.0);
const CARD: Rect = rect(432.0, 24.0, 344.0, 504.0);
const FINGER_MM: f32 = 9.0;
/// A thin strip is still easy to click.
const SMALLEST_TARGET: f32 = 28.0;

const SENSITIVITY: (f64, f64) = (0.1, 10.0);
const WIDTH_MM: (f64, f64) = (1.0, 30.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Id {
    Edge(Edge),
    Action(Action),
    Sensitivity,
    Width,
    Reversed,
    Forward,
    Back,
    Screen(Screen),
    Apps,
    LevelBar,
    Startup,
}

pub struct View {
    pub config: Config,
    pub selected: Edge,
    /// The size of the touchpad in millimetres.
    pub pad: (f64, f64),
    pub touches: Vec<Contact>,
    pub hover: Option<Id>,
    pub focus: Id,
    /// The focus outline appears once the keyboard is used.
    pub show_focus: bool,
    /// The shortcut field that waits for a key press.
    pub capturing: Option<Id>,
    pub problem: Option<String>,
    pub light: bool,
}

struct Colors {
    window: u32,
    card: u32,
    text: u32,
    dim: u32,
    control: u32,
    hover: u32,
    border: u32,
    accent: u32,
    on_accent: u32,
    problem: u32,
}

const LIGHT: Colors = Colors {
    window: 0xFF_F3_F3_F3,
    card: 0xFF_FF_FF_FF,
    text: 0xFF_1B_1B_1B,
    dim: 0xFF_5C_5C_5C,
    control: 0xFF_F0_F0_F0,
    hover: 0xFF_E2_E2_E2,
    border: 0xFF_86_86_86,
    accent: 0xFF_00_5F_B8,
    on_accent: 0xFF_FF_FF_FF,
    problem: 0xFF_B3_1B_1B,
};

const DARK: Colors = Colors {
    window: 0xFF_20_20_20,
    card: 0xFF_2B_2B_2B,
    text: 0xFF_FF_FF_FF,
    dim: 0xFF_C4_C4_C4,
    control: 0xFF_3A_3A_3A,
    hover: 0xFF_48_48_48,
    border: 0xFF_9A_9A_9A,
    accent: 0xFF_60_CD_FF,
    on_accent: 0xFF_00_00_00,
    problem: 0xFF_FF_99_A4,
};

const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

impl View {
    pub fn edge(&self) -> &EdgeSettings {
        self.config.edge(self.selected)
    }

    pub fn edge_mut(&mut self) -> &mut EdgeSettings {
        self.config.edge_mut(self.selected)
    }

    /// Every control on screen, in the order that Tab visits them.
    pub fn controls(&self) -> Vec<(Id, Rect)> {
        let mut all: Vec<_> = [Edge::Left, Edge::Bottom, Edge::Right]
            .map(|edge| (Id::Edge(edge), self.strip(edge)))
            .into();
        let x = CARD.x + 20.0;
        for (i, action) in Action::ALL.into_iter().enumerate() {
            let (column, row) = ((i % 2) as f32, (i / 2) as f32);
            let place = rect(x + column * 156.0, 84.0 + row * 42.0, 148.0, 34.0);
            all.push((Id::Action(action), place));
        }
        let action = self.edge().action;
        if action != Action::Off {
            all.push((Id::Width, rect(x, 312.0, 304.0, 28.0)));
            if action != Action::Track {
                all.push((Id::Sensitivity, rect(x, 368.0, 304.0, 28.0)));
            }
            all.push((Id::Reversed, rect(x, 404.0, 304.0, 36.0)));
        }
        if action == Action::Shortcuts {
            all.push((Id::Forward, rect(x, 470.0, 148.0, 36.0)));
            all.push((Id::Back, rect(x + 156.0, 470.0, 148.0, 36.0)));
        }
        for (i, screen) in SCREENS.into_iter().enumerate() {
            let place = rect(168.0 + i as f32 * 81.5, 354.0, 77.0, 32.0);
            all.push((Id::Screen(screen), place));
        }
        all.push((Id::Apps, rect(168.0, 398.0, 240.0, 32.0)));
        all.push((Id::LevelBar, rect(24.0, 440.0, 384.0, 36.0)));
        all.push((Id::Startup, rect(24.0, 484.0, 384.0, 36.0)));
        all
    }

    pub fn place(&self, id: Id) -> Option<Rect> {
        let mut controls = self.controls().into_iter();
        controls.find(|(other, _)| *other == id).map(|(_, r)| r)
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Id> {
        let grow = |(id, r): (Id, Rect)| {
            let extra = |size: f32| (SMALLEST_TARGET - size).max(0.0);
            let (dx, dy) = (extra(r.w), extra(r.h));
            let grown = match id {
                Id::Edge(Edge::Left) => rect(r.x, r.y, r.w + dx, r.h),
                Id::Edge(Edge::Right) => rect(r.x - dx, r.y, r.w + dx, r.h),
                Id::Edge(Edge::Bottom) => rect(r.x, r.y - dy, r.w, r.h + dy),
                _ => r,
            };
            (id, grown)
        };
        let mut controls = self.controls().into_iter().map(grow);
        controls.find(|&(_, r)| contains(r, x, y)).map(|(id, _)| id)
    }

    fn is_chosen(&self, id: Id) -> bool {
        match id {
            Id::Edge(edge) => self.selected == edge,
            Id::Action(action) => self.edge().action == action,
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

    /// The next choice in the same set.
    pub fn next_choice(&self, back: bool) -> Id {
        let mut choices: Vec<_> = self.controls().into_iter().map(|(id, _)| id).collect();
        choices.retain(|id| same_group(*id, self.focus));
        let now = choices.iter().position(|id| *id == self.focus);
        let step = if back { choices.len() - 1 } else { 1 };
        now.map_or(self.focus, |i| choices[(i + step) % choices.len()])
    }

    /// Moves a slider to a point between its ends, from 0 to 1.
    pub fn set_slider(&mut self, id: Id, share: f64) {
        let share = share.clamp(0.0, 1.0);
        let edge = self.edge_mut();
        match id {
            Id::Sensitivity => edge.sensitivity = sensitivity_at(share),
            Id::Width => {
                let (low, high) = WIDTH_MM;
                edge.width_mm = (low + share * (high - low)).round();
            }
            _ => {}
        }
    }

    /// Moves a slider by one step.
    pub fn step_slider(&mut self, id: Id, up: bool) {
        let before = (self.edge().sensitivity, self.edge().width_mm);
        let mut share = self.slider(id);
        // Several small moves can round to the same value.
        while (self.edge().sensitivity, self.edge().width_mm) == before
            && share == share.clamp(0.0, 1.0)
        {
            share += if up { 0.01 } else { -0.01 };
            self.set_slider(id, share);
        }
    }

    fn slider(&self, id: Id) -> f64 {
        if id == Id::Sensitivity {
            // Half speed and double speed are equally far from the middle.
            let (low, high) = SENSITIVITY;
            (self.edge().sensitivity / low).ln() / (high / low).ln()
        } else {
            let (low, high) = WIDTH_MM;
            (self.edge().width_mm - low) / (high - low)
        }
    }

    /// The outline of the touchpad, and pixels per millimetre.
    fn pad_outline(&self) -> (Rect, f32) {
        let (w, h) = (self.pad.0 as f32, self.pad.1 as f32);
        let scale = (PAD.w / w).min(PAD.h / h);
        let (w, h) = (w * scale, h * scale);
        let x = PAD.x + (PAD.w - w) / 2.0;
        (rect(x, PAD.y + (PAD.h - h) / 2.0, w, h), scale)
    }

    fn strip(&self, edge: Edge) -> Rect {
        let (pad, scale) = self.pad_outline();
        let width = |edge| self.config.edge(edge).width_mm as f32 * scale;
        let (left, right, bottom) = (width(Edge::Left), width(Edge::Right), width(Edge::Bottom));
        match edge {
            Edge::Left => rect(pad.x, pad.y, left, pad.h),
            Edge::Right => rect(pad.x + pad.w - right, pad.y, right, pad.h),
            Edge::Bottom => rect(
                pad.x + left + 3.0,
                pad.y + pad.h - bottom,
                pad.w - left - right - 6.0,
                bottom,
            ),
        }
    }

    fn is_touched(&self, edge: Edge) -> bool {
        let width = self.config.edge(edge).width_mm;
        self.touches.iter().any(|c| match edge {
            Edge::Left => c.x <= width,
            Edge::Right => self.pad.0 - c.x <= width,
            Edge::Bottom => self.pad.1 - c.y <= width,
        })
    }

    pub fn draw(&self, scale: f32) -> Canvas {
        let size = |length: f32| (length * scale).round() as i32;
        let colors = if self.light { &LIGHT } else { &DARK };
        let mut painter = Painter {
            canvas: Canvas::new(size(WIDTH), size(HEIGHT)),
            scale,
            colors,
        };
        // The edges of a shape are blended, so this one extends past the window.
        let all = rect(-2.0, -2.0, WIDTH + 4.0, HEIGHT + 4.0);
        painter.fill(all, 0.0, colors.window);
        self.draw_pad(&mut painter);
        self.draw_labels(&mut painter);
        for (id, place) in self.controls() {
            if !matches!(id, Id::Edge(_)) {
                self.draw_control(&mut painter, id, place);
            }
            if self.show_focus && self.focus == id {
                let ring = rect(place.x - 3.0, place.y - 3.0, place.w + 6.0, place.h + 6.0);
                painter.outline(ring, 7.0, 2.0, colors.text);
            }
        }
        painter.canvas
    }

    fn draw_pad(&self, p: &mut Painter) {
        let c = p.colors;
        let (pad, scale) = self.pad_outline();
        p.fill(pad, 10.0, c.card);
        for edge in [Edge::Left, Edge::Right, Edge::Bottom] {
            let strip = self.strip(edge);
            let off = self.config.edge(edge).action == Action::Off;
            let selected = self.selected == edge;
            let hover = self.hover == Some(Id::Edge(edge));
            let alpha = |color: u32, alpha: u32| color & 0x00_FF_FF_FF | alpha << 24;
            let color = if self.is_touched(edge) && !off {
                c.accent
            } else if off {
                alpha(c.border, if hover { 0x40 } else { 0x18 })
            } else if selected {
                alpha(c.accent, 0x70)
            } else {
                alpha(c.border, if hover { 0x90 } else { 0x60 })
            };
            p.fill(strip, 10.0, color);
            if selected {
                p.outline(strip, 10.0, 2.0, c.accent);
            }

            let name = action_name(self.config.edge(edge).action);
            let middle = pad.y + pad.h / 2.0 - 10.0;
            let half = pad.w / 2.0 - 24.0;
            let (place, align) = match edge {
                Edge::Left => (
                    rect(strip.x + strip.w + 10.0, middle, half - strip.w, 20.0),
                    Align::Left,
                ),
                Edge::Right => (
                    rect(pad.x + pad.w / 2.0 + 14.0, middle, half - strip.w, 20.0),
                    Align::Right,
                ),
                Edge::Bottom => (rect(strip.x, strip.y - 28.0, strip.w, 20.0), Align::Center),
            };
            let (font, color) = if selected {
                (BOLD, c.text)
            } else {
                (FONT, c.dim)
            };
            p.text(name, font, 13.0, align, place, color);
        }
        p.outline(pad, 10.0, 1.5, c.border);
        for touch in &self.touches {
            let size = FINGER_MM * scale;
            let (x, y) = (touch.x as f32 * scale, touch.y as f32 * scale);
            let place = rect(pad.x + x - size / 2.0, pad.y + y - size / 2.0, size, size);
            p.fill(place, size / 2.0, c.text & 0x00_FF_FF_FF | 0x60_00_00_00);
        }
    }

    fn draw_labels(&self, p: &mut Painter) {
        let c = p.colors;
        let (note, color) = match &self.problem {
            Some(problem) => (problem.as_str(), c.problem),
            None => (
                "Click an edge to change it. The edge you touch lights up.",
                c.dim,
            ),
        };
        p.wrapped(note, 12.0, rect(24.0, 284.0, 384.0, 34.0), color);
        p.text(
            "All edges",
            BOLD,
            15.0,
            Align::Left,
            rect(24.0, 322.0, 300.0, 22.0),
            c.text,
        );
        for (text, y) in [
            ("Brightness changes", 354.0),
            ("Gestures are off in", 398.0),
        ] {
            let place = rect(24.0, y, 140.0, 32.0);
            p.text(text, FONT, 14.0, Align::Left, place, c.text);
        }

        p.fill(CARD, 8.0, c.card);
        let x = CARD.x + 20.0;
        let title = match self.selected {
            Edge::Left => "Left edge",
            Edge::Right => "Right edge",
            Edge::Bottom => "Bottom edge",
        };
        let place = rect(x, 40.0, 304.0, 28.0);
        p.text(title, BOLD, 20.0, Align::Left, place, c.text);
        let hint = hint(self.selected, self.edge());
        p.wrapped(&hint, 12.0, rect(x, 252.0, 304.0, 34.0), c.dim);
        if self.edge().action == Action::Shortcuts {
            let (forward, back) = directions(self.selected, self.edge().reversed);
            for (direction, x) in [(forward, x), (back, x + 156.0)] {
                let text = format!("Slide {direction}");
                let place = rect(x, 446.0, 148.0, 20.0);
                p.text(&text, FONT, 13.0, Align::Left, place, c.text);
            }
        }
    }

    fn draw_control(&self, p: &mut Painter, id: Id, place: Rect) {
        let hover = self.hover == Some(id);
        let edge = self.edge();
        match id {
            Id::Edge(_) => {}
            Id::Action(action) => p.choice(action_name(action), place, self.is_chosen(id), hover),
            Id::Screen(screen) => {
                let name = match screen {
                    Screen::Laptop => "Laptop",
                    Screen::External => "External",
                    Screen::Both => "Both",
                };
                p.choice(name, place, self.is_chosen(id), hover);
            }
            Id::Sensitivity => {
                let value = if edge.sensitivity == 1.0 {
                    "Normal".to_string()
                } else {
                    format!("{}x", edge.sensitivity)
                };
                p.slider("Speed", &value, self.slider(id) as f32, place, hover);
            }
            Id::Width => {
                let value = format!("{} mm", edge.width_mm);
                p.slider("Strip width", &value, self.slider(id) as f32, place, hover);
            }
            Id::Reversed => p.toggle("Reverse the direction", edge.reversed, place, hover),
            Id::LevelBar => {
                p.toggle(
                    "Show the level on screen",
                    self.config.level_bar,
                    place,
                    hover,
                );
            }
            Id::Startup => {
                let on = self.config.start_with_windows;
                p.toggle("Start with Windows", on, place, hover);
            }
            Id::Apps => {
                let apps = &self.config.disabled_apps;
                let text = if apps.is_empty() {
                    "No apps".to_string()
                } else {
                    apps.join(", ")
                };
                p.button(&text, place, hover, false);
                let arrow = rect(place.x + place.w - 28.0, place.y, 20.0, place.h);
                let icons = w!("Segoe MDL2 Assets");
                let color = p.colors.text;
                p.text("\u{E70D}", icons, 10.0, Align::Center, arrow, color);
            }
            Id::Forward | Id::Back => {
                let shortcut = if id == Id::Forward {
                    &edge.forward
                } else {
                    &edge.back
                };
                let capturing = self.capturing == Some(id);
                let text = match shortcut {
                    _ if capturing => "Press the keys".to_string(),
                    Some(shortcut) => shortcut.to_string(),
                    None => "Not set".to_string(),
                };
                p.button(&text, place, hover, capturing);
            }
        }
    }
}

const SCREENS: [Screen; 3] = [Screen::Laptop, Screen::External, Screen::Both];

/// Whether both controls are choices for the same setting.
fn same_group(a: Id, b: Id) -> bool {
    discriminant(&a) == discriminant(&b)
}

/// Rounds to a value that is easy to read.
fn sensitivity_at(share: f64) -> f64 {
    let (low, high) = SENSITIVITY;
    let exact = low * (high / low).powf(share);
    // Dividing by a whole number gives the closest value to the decimal text.
    let steps_per_one = if exact < 1.0 {
        20.0
    } else if exact < 3.0 {
        10.0
    } else {
        2.0
    };
    (exact * steps_per_one).round() / steps_per_one
}

fn action_name(action: Action) -> &'static str {
    match action {
        Action::Volume => "Volume",
        Action::Brightness => "Brightness",
        Action::VideoSeek => "Video position",
        Action::Track => "Next track",
        Action::Scroll => "Scroll",
        Action::Zoom => "Zoom",
        Action::Shortcuts => "Shortcuts",
        Action::Off => "Off",
    }
}

/// The directions for more and less.
fn directions(edge: Edge, reversed: bool) -> (&'static str, &'static str) {
    let (more, less) = match edge {
        Edge::Left | Edge::Right => ("up", "down"),
        Edge::Bottom => ("right", "left"),
    };
    if reversed { (less, more) } else { (more, less) }
}

fn hint(edge: Edge, settings: &EdgeSettings) -> String {
    let (more, less) = directions(edge, settings.reversed);
    match settings.action {
        Action::Volume => format!("Slide {more} for louder and {less} for quieter."),
        Action::Brightness => format!("Slide {more} for brighter and {less} for darker."),
        Action::VideoSeek => {
            format!("Slide {more} to go forward. At normal speed, the edge covers the whole video.")
        }
        Action::Track => {
            format!("Slide {more} for the next track and {less} for the previous one.")
        }
        Action::Scroll if edge == Edge::Bottom => {
            format!("Slide {more} to scroll right and {less} to scroll left.")
        }
        Action::Scroll => format!("Slide {more} to scroll up and {less} to scroll down."),
        Action::Zoom => format!("Slide {more} to zoom in and {less} to zoom out."),
        Action::Shortcuts => {
            "Sliding presses the keys again and again. Click a field, then press the keys."
                .to_string()
        }
        Action::Off => "This edge works like the rest of the touchpad.".to_string(),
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
        rect(r.x * s, r.y * s, r.w * s, r.h * s)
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

    fn wrapped(&mut self, text: &str, size: f32, r: Rect, color: u32) {
        let style = Style {
            font: FONT,
            size: size * self.scale,
            align: Align::Left,
            wrap: true,
        };
        self.canvas.text(text, style, self.scaled(r), color);
    }

    fn choice(&mut self, text: &str, r: Rect, chosen: bool, hover: bool) {
        let c = self.colors;
        let (back, color, font) = if chosen {
            (c.accent, c.on_accent, BOLD)
        } else {
            (if hover { c.hover } else { c.control }, c.text, FONT)
        };
        self.fill(r, 5.0, back);
        self.text(text, font, 13.0, Align::Center, r, color);
    }

    fn button(&mut self, text: &str, r: Rect, hover: bool, active: bool) {
        let c = self.colors;
        self.fill(r, 5.0, if hover { c.hover } else { c.control });
        let (thickness, border) = if active {
            (2.0, c.accent)
        } else {
            (1.0, c.border)
        };
        self.outline(r, 5.0, thickness, border);
        let inner = rect(r.x + 12.0, r.y, r.w - 40.0, r.h);
        self.text(text, FONT, 13.0, Align::Left, inner, c.text);
    }

    /// The label and the value sit above the slider.
    fn slider(&mut self, label: &str, value: &str, share: f32, r: Rect, hover: bool) {
        let c = self.colors;
        let above = rect(r.x, r.y - 20.0, r.w, 20.0);
        self.text(label, FONT, 14.0, Align::Left, above, c.text);
        self.text(value, FONT, 13.0, Align::Right, above, c.dim);
        let share = share.clamp(0.0, 1.0);
        let middle = r.y + r.h / 2.0;
        let knob = r.x + share * (r.w - KNOB);
        self.fill(rect(r.x, middle - 2.0, r.w, 4.0), 2.0, c.border);
        let filled = rect(r.x, middle - 2.0, knob - r.x + KNOB / 2.0, 4.0);
        self.fill(filled, 2.0, c.accent);
        let grown = if hover { 2.0 } else { 0.0 };
        let size = KNOB + grown;
        let place = rect(knob - grown / 2.0, middle - size / 2.0, size, size);
        self.fill(place, size / 2.0, c.accent);
    }

    fn toggle(&mut self, label: &str, on: bool, r: Rect, hover: bool) {
        let c = self.colors;
        self.text(label, FONT, 14.0, Align::Left, r, c.text);
        let switch = rect(r.x + r.w - 42.0, r.y + r.h / 2.0 - 10.0, 40.0, 20.0);
        if on {
            self.fill(switch, 10.0, c.accent);
        } else {
            self.fill(switch, 10.0, if hover { c.hover } else { c.control });
            self.outline(switch, 10.0, 1.0, c.border);
        }
        let x = switch.x + if on { 23.0 } else { 3.0 };
        let color = if on { c.on_accent } else { c.border };
        self.fill(rect(x, switch.y + 3.0, 14.0, 14.0), 7.0, color);
    }
}

const KNOB: f32 = 16.0;

/// Where a point on a slider is between its ends.
pub fn slider_share(place: Rect, x: f32) -> f64 {
    ((x - place.x - KNOB / 2.0) / (place.w - KNOB)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View {
            config: Config::default(),
            selected: Edge::Left,
            pad: (117.0, 72.0),
            touches: Vec::new(),
            hover: None,
            focus: Id::Edge(Edge::Left),
            show_focus: false,
            capturing: None,
            problem: None,
            light: true,
        }
    }

    #[test]
    fn a_click_finds_every_control() {
        let mut view = view();
        view.config.left.action = Action::Shortcuts;
        view.config.left.width_mm = 1.0;
        for (id, r) in view.controls() {
            assert!(r.x >= 0.0 && r.x + r.w <= WIDTH, "{id:?}");
            assert!(r.y >= 0.0 && r.y + r.h <= HEIGHT, "{id:?}");
            assert_eq!(view.hit(r.x + r.w / 2.0, r.y + r.h / 2.0), Some(id));
        }
        // A thin strip can be clicked next to its edge.
        let strip = view.strip(Edge::Left);
        assert_eq!(view.hit(strip.x + 20.0, 100.0), Some(Id::Edge(Edge::Left)));
    }

    #[test]
    fn sliders_stay_in_range_and_reach_the_defaults() {
        let mut view = view();
        for id in [Id::Sensitivity, Id::Width] {
            for up in [true, false] {
                for _ in 0..200 {
                    view.step_slider(id, up);
                    assert!((0.1..=10.0).contains(&view.edge().sensitivity));
                    assert!((1.0..=30.0).contains(&view.edge().width_mm));
                }
            }
            assert!(view.slider(id).abs() < 1e-9, "{id:?} reaches its start");
        }
        view.set_slider(Id::Sensitivity, 0.5);
        assert_eq!(view.edge().sensitivity, 1.0);
    }

    #[test]
    fn tab_visits_each_setting_once() {
        let mut view = view();
        let mut seen = Vec::new();
        for _ in 0..9 {
            seen.push(view.focus);
            view.focus = view.next_group(false);
        }
        assert_eq!(view.focus, Id::Edge(Edge::Left));
        assert!(seen.contains(&Id::Action(Action::Volume)));
        assert!(seen.contains(&Id::Startup));
        assert_eq!(view.next_group(true), Id::Startup);
        assert_eq!(view.next_choice(false), Id::Edge(Edge::Bottom));
    }

    /// Writes pictures to `target/preview` for a person to look at.
    #[test]
    #[ignore = "writes files"]
    fn preview() {
        std::fs::create_dir_all("target/preview").unwrap();
        let light = view();
        let mut dark = view();
        dark.light = false;
        dark.selected = Edge::Bottom;
        dark.config.bottom = EdgeSettings {
            action: Action::Shortcuts,
            forward: "Ctrl+Tab".to_string().try_into().ok(),
            back: "Ctrl+Shift+Tab".to_string().try_into().ok(),
            ..dark.config.bottom.clone()
        };
        dark.config.right.action = Action::Off;
        dark.config.disabled_apps = vec!["photoshop.exe".into(), "some-long-game.exe".into()];
        dark.touches = vec![Contact {
            id: 0,
            x: 4.0,
            y: 30.0,
        }];
        dark.show_focus = true;
        dark.focus = Id::Width;
        dark.capturing = Some(Id::Back);
        for (name, view, scale) in [("window-light", light, 1.0), ("window-dark", dark, 1.5)] {
            let canvas = view.draw(scale);
            let pixels = canvas.pixels().iter();
            let bytes: Vec<u8> = pixels.flat_map(|p| p.to_le_bytes()).collect();
            let file = format!("{name}-{}x{}.bgra", canvas.width, canvas.height);
            std::fs::write(format!("target/preview/{file}"), bytes).unwrap();
        }
    }
}
