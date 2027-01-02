//! The touchpad in the settings window: a slab with dots that rise under a
//! finger, a light in each edge strip and a round spot in each corner.
//!
//! The slab is drawn once and kept. Only the dots, lights and spots are drawn for
//! each frame, straight into the pixels, because there are about a thousand dots.

use std::f32::consts::PI;

use crate::canvas::{Canvas, Point, Rect};
use crate::gesture::{Contact, Corner, Edge, Spot};
use crate::matrix::adjugate;

pub const EDGES: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Bottom, Edge::Top];
pub const CORNERS: [Corner; 4] = [
    Corner::TopLeft,
    Corner::TopRight,
    Corner::BottomLeft,
    Corner::BottomRight,
];

/// How far the pad is turned and tilted, in radians.
const TURN: f32 = 0.628;
const TILT: f32 = 0.873;
/// How much the pad rises for each millimetre to the right and towards the
/// near side, and how high its middle is.
const SLOPE: Point = (5.0 / 117.0, -20.0 / 72.0);
const RAISED: f32 = 43.5;
/// The distance to the viewer. All sizes of the pad are in millimetres.
const DISTANCE: f32 = 300.0;
const THICKNESS: f32 = 7.0;
const CORNER: f32 = 6.0;

const DOT_SPACING: f32 = 3.0;
const DOT_RADIUS: f32 = 0.66;
/// How high a dot rises, and how far from the finger dots still rise.
const RISE: f32 = 16.0;
const REACH: f32 = 12.0;
/// How far a strip's light stays away from the side of the pad.
const INSET: f32 = 1.6;
/// How far every bar stops from the corners of the pad.
const BAR_END: f32 = 11.0;
const CORNER_GAP: f32 = 3.0;
const LIGHT_REACH: f32 = 16.0;
const HALO: f32 = 5.0;
/// How far from a bar its groove and soft edge reach.
const RIM: f32 = 1.5;
/// How much wider the groove is than the bar.
const GROOVE: f32 = 0.6;
/// How far the middle of a corner spot is from both sides, and its radius.
const SPOT_INSET: f32 = 4.5;
const SPOT_RADIUS: f32 = 3.0;
/// A click this far beside a spot still finds it.
const SPOT_REACH: f32 = 2.0;

/// The space for the pad in the window, in pixels at 100% scaling.
const CENTER: Point = (360.0, 202.0);
const ROOM: Point = (410.0, 300.0);

type Rgb = [f32; 3];

pub struct PadColors {
    pub top_far: u32,
    pub top_near: u32,
    pub side: u32,
    pub rim: u32,
    pub groove: u32,
    pub dot: u32,
    pub line: u32,
    pub light: u32,
    pub shadow: f32,
}

/// The width of each strip in the order of `EDGES`. An edge that is off has none.
pub type Widths = [Option<f32>; 4];

/// What the settings put on the pad.
pub struct Shown {
    pub widths: Widths,
    /// Which corners have an action, in the order of `CORNERS`.
    pub taps: [bool; 4],
    pub selected: Spot,
}

struct Dot {
    x: f32,
    y: f32,
    height: f32,
}

pub struct Pad {
    width: f32,
    height: f32,
    corner_widths: [u8; 4],
    zoom: f32,
    center: Point,
    /// How flat a circle on the pad looks.
    squash: f32,
    dots: Vec<Dot>,
    /// How brightly each strip is lit, and where along it the finger is.
    lit: [f32; 4],
    spot: [f32; 4],
    /// How far from the side of the pad each light reaches. It follows the
    /// width of the strip.
    reach: [f32; 4],
    active: [bool; 4],
    touches: Vec<Point>,
    /// How much of each pixel belongs to the top of the pad.
    top: Vec<u8>,
}

/// The light in a strip: a bar with round corners.
struct Bar {
    middle: Point,
    /// Half of its size.
    half: Point,
    radius: f32,
    upright: bool,
}

impl Bar {
    /// How far a point is outside the bar. It is negative inside.
    fn distance(&self, (x, y): Point) -> f32 {
        let dx = (x - self.middle.0).abs() - self.half.0 + self.radius;
        let dy = (y - self.middle.1).abs() - self.half.1 + self.radius;
        // Only a round corner needs the slow `hypot`.
        let outside = if dx > 0.0 && dy > 0.0 {
            dx.hypot(dy)
        } else {
            dx.max(dy).max(0.0)
        };
        outside + dx.max(dy).min(0.0) - self.radius
    }

    fn along(&self, (x, y): Point) -> f32 {
        if self.upright { y } else { x }
    }

    fn ends(&self) -> (f32, f32) {
        let (middle, half) = (self.along(self.middle), self.along(self.half));
        (middle - half, middle + half)
    }

    fn at(&self, along: f32) -> Point {
        if self.upright {
            (self.middle.0, along)
        } else {
            (along, self.middle.1)
        }
    }
}

/// How far the light of a strip reaches. The light of a thin strip is a little
/// wider than the strip, so that it stays visible.
fn reach(width: f32) -> f32 {
    if width < 8.0 {
        2.8 + (width - 1.0) * 4.8 / 7.0
    } else {
        width - 0.4
    }
}

/// Where the line to a label starts, and to which side of the pad it goes.
pub struct Callout {
    pub start: Point,
    pub to_right: bool,
}

impl Pad {
    pub fn new((width, height): (f64, f64), widths: &Widths) -> Self {
        let mut pad = Self {
            width: width as f32,
            corner_widths: [12; 4],
            height: height as f32,
            zoom: 1.0,
            center: (0.0, 0.0),
            squash: 1.0,
            dots: Vec::new(),
            lit: [0.0; 4],
            spot: [0.5; 4],
            reach: widths.map(|w| reach(w.unwrap_or(8.0))),
            active: widths.map(|width| width.is_some()),
            touches: Vec::new(),
            top: Vec::new(),
        };
        let corners: Vec<_> = pad
            .outline()
            .into_iter()
            .map(|(x, y)| pad.project(x, y, 0.0))
            .collect();
        let range = |pick: fn(&Point) -> f32| {
            let values = corners.iter().map(pick);
            let low = values.clone().fold(f32::MAX, f32::min);
            (low, values.fold(f32::MIN, f32::max))
        };
        let ((left, right), (top, bottom)) = (range(|p| p.0), range(|p| p.1));
        pad.zoom = (ROOM.0 / (right - left)).min(ROOM.1 / (bottom - top));
        pad.center = (
            CENTER.0 - (left + right) / 2.0 * pad.zoom,
            CENTER.1 - (top + bottom) / 2.0 * pad.zoom,
        );
        pad.squash = pad.squash();
        pad.add_dots();
        pad
    }

    fn squash(&self) -> f32 {
        let (x, y) = (self.width / 2.0, self.height / 2.0);
        let (middle, size) = self.look(self.place(x, y, 0.0));
        let right = self.project(x + 1.0, y, 0.0);
        let near = self.project(x, y + 1.0, 0.0);
        let area =
            (right.0 - middle.0) * (near.1 - middle.1) - (right.1 - middle.1) * (near.0 - middle.0);
        area.abs() / (size * size)
    }

    pub fn is_size(&self, width: f64, height: f64) -> bool {
        (self.width, self.height) == (width as f32, height as f32)
    }

    fn add_dots(&mut self) {
        let count = |length: f32| (length / DOT_SPACING).floor() as i32;
        let (columns, rows) = (count(self.width), count(self.height));
        let first = |length: f32, count: i32| (length - (count - 1) as f32 * DOT_SPACING) / 2.0;
        for row in 0..rows {
            for column in 0..columns {
                let x = first(self.width, columns) + column as f32 * DOT_SPACING;
                let y = first(self.height, rows) + row as f32 * DOT_SPACING;
                // Leaves out dots that would hang over a rounded corner.
                let over = |at: f32, length: f32| (CORNER - at).max(at - length + CORNER).max(0.0);
                if over(x, self.width).hypot(over(y, self.height)) < CORNER - 1.0 {
                    let height = 0.0;
                    self.dots.push(Dot { x, y, height });
                }
            }
        }
        // Dots in front cover the ones behind them.
        let depth = |d: &Dot| d.x * TURN.sin() + d.y * TURN.cos();
        self.dots.sort_by(|a, b| depth(a).total_cmp(&depth(b)));
    }

    /// Slopes and turns the pad. Returns right, near and up.
    fn place(&self, x: f32, y: f32, z: f32) -> (f32, f32, f32) {
        let (x, y) = (x - self.width / 2.0, y - self.height / 2.0);
        let up = RAISED + x * SLOPE.0 + y * SLOPE.1;
        // Dots rise away from the pad, not straight up.
        let z = z / SLOPE.0.hypot(SLOPE.1).hypot(1.0);
        let (x, y) = (x - SLOPE.0 * z, y - SLOPE.1 * z);
        let (sin, cos) = TURN.sin_cos();
        (x * cos - y * sin, x * sin + y * cos, up + z)
    }

    fn look(&self, (right, near, up): (f32, f32, f32)) -> (Point, f32) {
        let (sin, cos) = TILT.sin_cos();
        let size = DISTANCE / (DISTANCE - near * sin - up * cos) * self.zoom;
        let x = self.center.0 + right * size;
        let y = self.center.1 + (near * cos - up * sin) * size;
        ((x, y), size)
    }

    /// Where a point `z` above the pad is in the window.
    fn project(&self, x: f32, y: f32, z: f32) -> Point {
        self.look(self.place(x, y, z)).0
    }

    fn outline(&self) -> Vec<Point> {
        let (w, h, r) = (self.width, self.height, CORNER);
        let corners = [
            (w - r, r, -PI / 2.0),
            (w - r, h - r, 0.0),
            (r, h - r, PI / 2.0),
            (r, r, PI),
        ];
        let mut points = Vec::new();
        for (x, y, from) in corners {
            for i in 0..=8 {
                let (sin, cos) = (from + i as f32 * PI / 16.0).sin_cos();
                points.push((x + r * cos, y + r * sin));
            }
        }
        points
    }

    fn ends(&self, edge: Edge) -> (f32, f32) {
        let length = if edge.is_level() {
            self.width
        } else {
            self.height
        };
        let mut start = BAR_END;
        let mut end = length - BAR_END;
        if edge.is_level() {
            let (left, right) = if edge == Edge::Top {
                (Corner::TopLeft, Corner::TopRight)
            } else {
                (Corner::BottomLeft, Corner::BottomRight)
            };
            start = start.max(self.spot_bar(left).ends().1 + CORNER_GAP);
            end = end.min(self.spot_bar(right).ends().0 - CORNER_GAP);
        }
        if end - start < 2.0 {
            return (length / 2.0 - 1.0, length / 2.0 + 1.0);
        }
        (start, end)
    }

    fn bar(&self, edge: Edge) -> Bar {
        let (start, end) = self.ends(edge);
        let center = (start + end) / 2.0;
        let span = (end - start) / 2.0;
        let (w, h) = (self.width, self.height);
        let deep = self.reach[edge as usize];
        let (middle, half) = ((INSET + deep) / 2.0, (deep - INSET) / 2.0);
        let radius = half.min(3.4);
        if !edge.is_level() {
            Bar {
                middle: (
                    if edge == Edge::Left {
                        middle
                    } else {
                        w - middle
                    },
                    center,
                ),
                half: (half, span),
                radius: radius.min(span),
                upright: true,
            }
        } else {
            Bar {
                middle: (
                    center,
                    if edge == Edge::Top {
                        middle
                    } else {
                        h - middle
                    },
                ),
                half: (span, half),
                radius: radius.min(span),
                upright: false,
            }
        }
    }

    fn distances(&self, (x, y): Point) -> [f32; 4] {
        [x, self.width - x, self.height - y, y]
    }

    pub fn set_corner_widths(&mut self, widths: [u8; 4]) {
        self.corner_widths = widths;
    }

    fn spot_half(&self, corner: Corner) -> f32 {
        f32::from(self.corner_widths[corner as usize]) / 2.0 - (SPOT_INSET - SPOT_RADIUS)
    }

    fn spot_middle(&self, corner: Corner) -> Point {
        let inset = SPOT_INSET + self.spot_half(corner) - SPOT_RADIUS;
        let (near, far_x, far_y) = (SPOT_INSET, self.width - inset, self.height - SPOT_INSET);
        match corner {
            Corner::TopLeft => (inset, near),
            Corner::TopRight => (far_x, near),
            Corner::BottomLeft => (inset, far_y),
            Corner::BottomRight => (far_x, far_y),
        }
    }

    /// The horizontal extent follows the configured corner width.
    fn spot_bar(&self, corner: Corner) -> Bar {
        Bar {
            middle: self.spot_middle(corner),
            half: (self.spot_half(corner), SPOT_RADIUS),
            radius: self.spot_half(corner).min(SPOT_RADIUS),
            upright: false,
        }
    }

    /// Where the middle of a corner spot is in the window.
    pub fn spot_center(&self, corner: Corner) -> Point {
        let (x, y) = self.spot_middle(corner);
        self.project(x, y, 0.0)
    }

    /// The smallest box in the window around a corner spot.
    pub fn spot_box(&self, corner: Corner) -> Rect {
        let (x, y) = self.spot_middle(corner);
        let (mut low, mut high) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        for i in 0..32 {
            let (sin, cos) = (i as f32 * PI / 16.0).sin_cos();
            let point = self.project(x + self.spot_half(corner) * cos, y + SPOT_RADIUS * sin, 0.0);
            low = (low.0.min(point.0), low.1.min(point.1));
            high = (high.0.max(point.0), high.1.max(point.1));
        }
        Rect {
            x: low.0,
            y: low.1,
            w: high.0 - low.0,
            h: high.1 - low.1,
        }
    }

    /// The corner spot at a point in the window, or just beside it.
    pub fn corner_at(&self, point: Point) -> Option<Corner> {
        let place = self.to_pad(1.0, 0.0).apply(point);
        CORNERS
            .into_iter()
            .find(|&corner| self.spot_bar(corner).distance(place) <= SPOT_REACH)
    }

    /// Whether a strip's light or a corner spot takes the place of a dot.
    fn is_covered(&self, point: Point, widths: &Widths, taps: [bool; 4]) -> bool {
        EDGES
            .into_iter()
            .any(|edge| widths[edge as usize].is_some() && self.bar(edge).distance(point) < 0.9)
            || CORNERS
                .into_iter()
                .zip(taps)
                .any(|(corner, on)| on && self.spot_bar(corner).distance(point) < 0.9)
    }

    /// The strip that a point on the pad belongs to.
    fn strip_at(&self, point: Point, widths: &Widths) -> Option<Edge> {
        let distances = self.distances(point);
        EDGES
            .into_iter()
            .find(|&edge| widths[edge as usize].is_some_and(|w| distances[edge as usize] <= w))
    }

    /// The strip at a point in the window. Thin strips are easier to hit.
    pub fn hit(&self, point: Point, widths: &Widths) -> Option<Edge> {
        let distances = self.distances(self.to_pad(1.0, 0.0).apply(point));
        if distances.iter().any(|&distance| distance < 0.0) {
            return None;
        }
        EDGES
            .into_iter()
            .find(|&edge| distances[edge as usize] <= widths[edge as usize].unwrap_or(0.0).max(8.0))
    }

    /// The line to the label of a strip starts in its middle.
    pub fn callout(&self, edge: Edge) -> Callout {
        let (w, h) = (self.width, self.height);
        let beyond = |mm: f32| {
            let (x, y) = match edge {
                Edge::Left => (-mm, h / 2.0),
                Edge::Right => (w + mm, h / 2.0),
                Edge::Bottom => (w / 2.0, h + mm),
                Edge::Top => (w / 2.0, -mm),
            };
            self.project(x, y, 0.0)
        };
        Callout {
            start: beyond(-INSET),
            to_right: beyond(12.0).0 > beyond(0.0).0,
        }
    }

    pub fn is_lit(&self, edge: Edge) -> bool {
        self.lit[edge as usize] > 0.4
    }

    /// Returns whether a finger is somewhere else than before.
    pub fn touch(&mut self, contacts: &[Contact]) -> bool {
        let touches = contacts.iter().map(|c| (c.x as f32, c.y as f32)).collect();
        let changed = self.touches != touches;
        self.touches = touches;
        changed
    }

    /// A finger that rests can belong to another strip after a change.
    pub fn is_touched(&self) -> bool {
        !self.touches.is_empty()
    }

    /// Whether the lights still have to follow a change of the widths.
    pub fn is_resizing(&self, widths: &Widths) -> bool {
        self.active != widths.map(|width| width.is_some())
            || (0..4).any(|i| self.reach[i] != reach(widths[i].unwrap_or(8.0)))
    }

    /// Moves everything towards where it belongs. Returns whether it still moves.
    pub fn step(&mut self, widths: &Widths, seconds: f32, animate: bool) -> bool {
        self.active = widths.map(|width| width.is_some());
        let share = |speed: f32| {
            if animate {
                1.0 - (-seconds * speed).exp()
            } else {
                1.0
            }
        };
        let mut moving = false;
        let mut approach = |value: &mut f32, target: f32, speed: f32, close: f32| {
            *value += (target - *value) * share(speed);
            if (target - *value).abs() < close {
                *value = target;
            } else {
                moving = true;
            }
        };

        let mut on_strip = [None; 4];
        let mut free = Vec::new();
        for &touch in &self.touches {
            match self.strip_at(touch, widths) {
                Some(edge) => on_strip[edge as usize] = Some(touch),
                None => free.push(touch),
            }
        }
        for i in 0..4 {
            let target = reach(widths[i].unwrap_or(8.0));
            approach(&mut self.reach[i], target, 18.0, 0.03);
        }
        for edge in EDGES {
            let i = edge as usize;
            let bar = self.bar(edge);
            if let Some(touch) = on_strip[i] {
                let (from, to) = bar.ends();
                let target = ((bar.along(touch) - from) / (to - from)).clamp(0.0, 1.0);
                // A new touch lights up where it lands.
                let speed = if self.lit[i] < 0.05 { 1000.0 } else { 30.0 };
                approach(&mut self.spot[i], target, speed, 0.001);
                approach(&mut self.lit[i], 1.0, 20.0, 0.01);
            } else {
                approach(&mut self.lit[i], 0.0, 7.0, 0.01);
            }
        }
        for dot in &mut self.dots {
            let target = free
                .iter()
                .map(|(x, y)| (dot.x - x).hypot(dot.y - y) / REACH)
                .map(|distance| RISE * (-distance * distance * 2.2).exp())
                .fold(0.0, f32::max);
            let target = if target < 0.25 { 0.0 } else { target };
            let speed = if target > dot.height { 26.0 } else { 9.0 };
            approach(&mut dot.height, target, speed, 0.05);
        }
        moving
    }

    /// Draws the slab and keeps what `draw_moving` needs. `offset` is where the
    /// window starts in the canvas, in pixels at 100% scaling.
    pub fn draw_still(&mut self, canvas: &mut Canvas, scale: f32, offset: f32, colors: &PadColors) {
        let to_pixels = |(x, y): Point| ((x + offset) * scale, (y + offset) * scale);
        let outline = self.outline();
        let layer = |z: f32| -> Vec<Point> {
            let points = outline.iter();
            points
                .map(|&(x, y)| to_pixels(self.project(x, y, z)))
                .collect()
        };
        // The shadow stays on the ground, so the lifted side stands above it.
        let ground: Vec<_> = outline
            .iter()
            .map(|&(x, y)| {
                let (right, near, _) = self.place(x, y, 0.0);
                to_pixels(self.look((right, near, -THICKNESS - 5.0)).0)
            })
            .collect();
        let (w, h) = (canvas.width as usize, canvas.height as usize);
        let mut shadow = cover(w, h, &ground);
        for _ in 0..3 {
            blur(&mut shadow, w, h, (9.0 * scale) as usize);
        }
        for (pixel, cover) in canvas.pixels_mut().iter_mut().zip(&shadow) {
            if *cover > 0 && *pixel >> 24 == 255 {
                blend(pixel, [0.0; 3], f32::from(*cover) / 255.0 * colors.shadow);
            }
        }

        for i in (1..=14).rev() {
            canvas.polygon(&layer(-THICKNESS * i as f32 / 14.0), colors.side);
        }
        let top = layer(0.0);
        let far = to_pixels(self.project(0.0, 0.0, 0.0)).1;
        let near = to_pixels(self.project(self.width, self.height, 0.0)).1;
        let across = [(0.0, far), (0.0, near)];
        canvas.gradient(&top, across, colors.top_far, colors.top_near);

        canvas.outline_polygon(&top, scale, colors.rim);
        self.top = cover(w, h, &top);
    }

    /// Draws the dots, lights and corner spots over the slab from `draw_still`,
    /// which has to be drawn with the same scale and offset.
    pub fn draw_moving(
        &self,
        canvas: &mut Canvas,
        shown: &Shown,
        scale: f32,
        offset: f32,
        colors: &PadColors,
    ) {
        let (widths, taps, selected) = (&shown.widths, shown.taps, shown.selected);
        let to_pixels = |(x, y): Point| ((x + offset) * scale, (y + offset) * scale);
        let look = |x: f32, y: f32, z: f32| {
            let (point, size) = self.look(self.place(x, y, z));
            (to_pixels(point), size * scale)
        };
        let squash = self.squash;
        let width = canvas.width as usize;
        let mut raster = Raster {
            pixels: canvas.pixels_mut(),
            width,
        };
        let light = rgb(colors.light);

        for &touch in &self.touches {
            if self.strip_at(touch, widths).is_none() {
                let (center, size) = look(touch.0, touch.1, 0.0);
                raster.glow(center, REACH * 1.9 * size, squash, light, 0.26, &self.top);
            }
        }
        let to_pad = self.to_pad(scale, offset);
        let mut order = EDGES;
        order.sort_by_key(|&edge| selected == Spot::Edge(edge));
        let mut drawn = Vec::new();
        for edge in order {
            let i = edge as usize;
            let on = widths[i].is_some();
            let bar = self.bar(edge);
            let (from, to) = bar.ends();
            let spot = from + (to - from) * self.spot[i];
            let lit = if on { self.lit[i] } else { 0.0 };
            if lit > 0.0 {
                let (x, y) = bar.at(spot);
                let (center, size) = look(x, y, 0.0);
                let strength = 0.34 * lit;
                raster.glow(center, 20.0 * size, squash, light, strength, &self.top);
            }
            let idle = match (on, selected == Spot::Edge(edge)) {
                (true, true) => 0.95,
                (true, false) => 0.45,
                (false, true) => 0.5,
                (false, false) => 0.16,
            };
            let look = BarLook {
                spot,
                lit,
                idle,
                has_groove: on,
                line: rgb(colors.line),
                light,
                groove: rgb(colors.groove),
            };
            let around = if lit > 0.0 { HALO } else { RIM };
            let (x, y) = (bar.half.0 + around, bar.half.1 + around);
            let corners = [(-x, -y), (x, -y), (x, y), (-x, y)]
                .map(|(x, y)| to_pixels(self.project(bar.middle.0 + x, bar.middle.1 + y, 0.0)));
            let under = if on { &drawn[..] } else { &[] };
            raster.bar(&bar, &look, under, corners, &to_pad);
            if on {
                drawn.push(bar);
            }
        }

        // After the bars, so that a spot is on top of a bar that reaches it.
        for (corner, on) in CORNERS.into_iter().zip(taps) {
            let bar = self.spot_bar(corner);
            let idle = match (on, selected == Spot::Corner(corner)) {
                (_, true) => 0.95,
                (true, false) => 0.45,
                (false, false) => 0.16,
            };
            let look = BarLook {
                spot: 0.0,
                lit: 0.0,
                idle,
                has_groove: on,
                line: rgb(colors.line),
                light,
                groove: rgb(colors.groove),
            };
            let reach = bar.half.0.max(SPOT_RADIUS) + RIM;
            let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| {
                let (x, y) = (bar.middle.0 + x * reach, bar.middle.1 + y * reach);
                to_pixels(self.project(x, y, 0.0))
            });
            raster.bar(&bar, &look, &[], corners, &to_pad);
        }

        // A selected spot is bright, so the dots under it would show.
        let taps = CORNERS.map(|c| taps[c as usize] || selected == Spot::Corner(c));
        let idle = rgb(colors.dot);
        for dot in &self.dots {
            if self.is_covered((dot.x, dot.y), widths, taps) {
                continue;
            }
            let (ground, size) = look(dot.x, dot.y, 0.0);
            let radius = DOT_RADIUS * size;
            if dot.height == 0.0 {
                raster.disc(ground, radius, squash, idle, 1.0);
                continue;
            }
            let raised = (dot.height / RISE).min(1.0);
            let color = mix(idle, light, (raised * 2.4).min(1.0));
            let radius = radius * (1.0 + raised * 0.8);
            let shade = colors.shadow * 0.7 * (raised * 6.0).min(1.0);
            raster.disc(ground, radius, squash, [0.0; 3], shade);
            let (center, _) = look(dot.x, dot.y, dot.height);
            // A flat dot turns into a ball as it leaves the pad.
            let round = (raised * 8.0).min(1.0);
            let squash = squash + (1.0 - squash) * round;
            raster.ball(center, radius, squash, color, round);
        }
    }

    /// Turns pixels of the canvas back into places on the pad. The steps of the
    /// perspective are linear before the last division, so a 3 by 3 matrix
    /// holds them and its inverse undoes them.
    fn to_pad(&self, scale: f32, offset: f32) -> Matrix {
        let (sin, cos) = TILT.sin_cos();
        let column = |(right, near, up): (f32, f32, f32), one: f32| {
            let depth = DISTANCE * one - near * sin - up * cos;
            let zoom = DISTANCE * self.zoom * scale;
            [
                right * zoom + (self.center.0 + offset) * scale * depth,
                (near * cos - up * sin) * zoom + (self.center.1 + offset) * scale * depth,
                depth,
            ]
        };
        let origin = self.place(0.0, 0.0, 0.0);
        let step = |x: f32, y: f32| {
            let to = self.place(x, y, 0.0);
            column((to.0 - origin.0, to.1 - origin.1, to.2 - origin.2), 0.0)
        };
        let (a, b, c) = (step(1.0, 0.0), step(0.0, 1.0), column(origin, 1.0));
        // Without dividing by the determinant, because the scale cancels out.
        Matrix(adjugate([a, b, c]))
    }
}

struct Matrix([[f32; 3]; 3]);

impl Matrix {
    fn apply(&self, (x, y): Point) -> Point {
        let [a, b, c] = self.0.map(|row| row[0] * x + row[1] * y + row[2]);
        (a / c, b / c)
    }
}

/// How a strip's light looks at the moment.
struct BarLook {
    /// Where along the strip the finger is, in millimetres.
    spot: f32,
    lit: f32,
    /// How visible the bar is without a finger.
    idle: f32,
    has_groove: bool,
    line: Rgb,
    light: Rgb,
    groove: Rgb,
}

/// How much of each pixel a shape covers, from 0 to 255.
fn cover(width: usize, height: usize, points: &[Point]) -> Vec<u8> {
    let mut canvas = Canvas::new(width as i32, height as i32);
    canvas.polygon(points, 0xFF_FF_FF_FF);
    canvas.pixels().iter().map(|p| (p >> 24) as u8).collect()
}

/// Averages each pixel with its neighbours, first in rows and then in columns.
fn blur(values: &mut [u8], width: usize, height: usize, radius: usize) {
    let mut line = Vec::new();
    let mut run = |start: usize, step: usize, count: usize| {
        line.clear();
        line.extend((0..count).map(|i| u32::from(values[start + i * step])));
        let window = 2 * radius as u32 + 1;
        let mut sum: u32 = line.iter().take(radius).sum();
        for i in 0..count {
            sum += line.get(i + radius).copied().unwrap_or(0);
            values[start + i * step] = (sum / window) as u8;
            sum -= if i >= radius { line[i - radius] } else { 0 };
        }
    };
    for row in 0..height {
        run(row * width, 1, width);
    }
    for column in 0..width {
        run(column, width, height);
    }
}

fn rgb(color: u32) -> Rgb {
    [16, 8, 0].map(|shift| (color >> shift & 0xFF) as f32)
}

fn mix(from: Rgb, to: Rgb, share: f32) -> Rgb {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * share)
}

/// Puts a colour over a pixel that has no transparency.
fn blend(pixel: &mut u32, color: Rgb, alpha: f32) {
    let [r, g, b] = mix(rgb(*pixel), color, alpha).map(|v| (v + 0.5) as u32);
    *pixel = 0xFF << 24 | r << 16 | g << 8 | b;
}

/// The pixels of a row that can be inside a shape with four straight sides. The
/// bars are slanted, so this is a small part of the box around one.
fn row(corners: &[Point; 4], y: f32, limit: usize) -> std::ops::Range<usize> {
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for (i, a) in corners.iter().enumerate() {
        let b = corners[(i + 1) % 4];
        if (a.1 <= y) != (b.1 <= y) {
            let x = a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1);
            (low, high) = (low.min(x), high.max(x));
        }
    }
    (low - 1.0).max(0.0) as usize..((high + 2.0).max(0.0) as usize).min(limit)
}

struct Raster<'a> {
    pixels: &'a mut [u32],
    width: usize,
}

impl Raster<'_> {
    /// Visits the pixels of an ellipse with their offset from its centre, in
    /// radii.
    fn each(
        &mut self,
        center: Point,
        radius: f32,
        squash: f32,
        mut paint: impl FnMut(&mut u32, usize, f32, f32),
    ) {
        let (rx, ry) = (radius, radius * squash);
        let height = self.pixels.len() / self.width;
        let range = |center: f32, radius: f32, limit: usize| {
            let from = (center - radius - 1.0).max(0.0) as usize;
            from..((center + radius + 2.0).max(0.0) as usize).min(limit)
        };
        for y in range(center.1, ry, height) {
            for x in range(center.0, rx, self.width) {
                let dx = (x as f32 + 0.5 - center.0) / rx;
                let dy = (y as f32 + 0.5 - center.1) / ry;
                let index = y * self.width + x;
                paint(&mut self.pixels[index], index, dx, dy);
            }
        }
    }

    fn disc(&mut self, center: Point, radius: f32, squash: f32, color: Rgb, alpha: f32) {
        let soft = radius * squash.sqrt();
        self.each(center, radius, squash, |pixel, _, dx, dy| {
            let cover = ((1.0 - dx.hypot(dy)) * soft + 0.5).clamp(0.0, 1.0);
            if cover > 0.0 {
                blend(pixel, color, alpha * cover);
            }
        });
    }

    /// A disc with a highlight at the top left. `round` fades the highlight in.
    fn ball(&mut self, center: Point, radius: f32, squash: f32, color: Rgb, round: f32) {
        let bright = mix(color, [255.0; 3], 0.55 * round);
        let dark = mix(color, [0.0; 3], 0.28 * round);
        let soft = radius * squash.sqrt();
        self.each(center, radius, squash, |pixel, _, dx, dy| {
            let cover = ((1.0 - dx.hypot(dy)) * soft + 0.5).clamp(0.0, 1.0);
            if cover > 0.0 {
                let from_light = (dx + 0.35).hypot(dy + 0.4) / 1.35;
                let color = if from_light < 0.45 {
                    mix(bright, color, from_light / 0.45)
                } else {
                    mix(color, dark, ((from_light - 0.45) / 0.55).min(1.0))
                };
                blend(pixel, color, cover);
            }
        });
    }

    /// A strip's light, the dark groove around it, and a halo when it is lit.
    /// `corners` surround all of it.
    fn bar(
        &mut self,
        bar: &Bar,
        look: &BarLook,
        under: &[Bar],
        corners: [Point; 4],
        to_pad: &Matrix,
    ) {
        let height = self.pixels.len() / self.width;
        // Deeper in the bar than this, a pixel cannot reach its edge. The far
        // pixels are the largest, and the distance grows no faster than the place
        // moves.
        let inside = corners
            .map(|(x, y)| {
                let at = to_pad.apply((x, y));
                let moved = |to: Point| (to.0 - at.0).hypot(to.1 - at.1);
                moved(to_pad.apply((x + 1.0, y))).max(moved(to_pad.apply((x, y + 1.0))))
            })
            .into_iter()
            .fold(0.0, f32::max);
        let apart = |a: f32, b: f32, halves: f32| (a - b).abs() - halves > RIM + inside;
        let under: Vec<_> = under
            .iter()
            .filter(|other| {
                !apart(bar.middle.0, other.middle.0, bar.half.0 + other.half.0)
                    && !apart(bar.middle.1, other.middle.1, bar.half.1 + other.half.1)
            })
            .collect();
        let range = |values: [f32; 4], limit: usize| {
            let low = values.into_iter().fold(f32::MAX, f32::min).max(0.0);
            let high = values.into_iter().fold(0.0, f32::max);
            low as usize..(high as usize + 1).min(limit)
        };
        for y in range(corners.map(|c| c.1), height) {
            for x in row(&corners, y as f32 + 0.5, self.width) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let place = to_pad.apply((px, py));
                let distance = bar.distance(place);
                if distance > HALO {
                    continue;
                }
                let pixel = &mut self.pixels[y * self.width + x];
                if look.lit > 0.0 && distance > 0.0 {
                    let near = 1.0 - distance / HALO;
                    blend(pixel, look.light, near * near * 0.5 * look.lit);
                }
                if distance > RIM.min(GROOVE + inside) {
                    continue;
                }
                let step = if distance < -inside && under.is_empty() {
                    // Any step gives full cover here.
                    0.01
                } else {
                    // How much the distance changes from this pixel to the next.
                    let right = bar.distance(to_pad.apply((px + 1.0, py))) - distance;
                    let below = bar.distance(to_pad.apply((px, py + 1.0))) - distance;
                    right.hypot(below).max(0.01)
                };
                let cover = |distance: f32| (0.5 - distance / step).clamp(0.0, 1.0);
                // In the shared area, every second 3 mm diagonal stripe stays skipped.
                let shared = under
                    .iter()
                    .map(|other| cover(other.distance(place)))
                    .fold(0.0_f32, f32::max);
                let stripe = if shared > 0.0 {
                    let t = (place.0 + place.1) / (3.0 * std::f32::consts::SQRT_2);
                    let into_kept = 3.0 * (0.5 - ((t + 0.5).rem_euclid(2.0) - 1.0).abs());
                    (0.5 + into_kept / step).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let show = 1.0 - shared * (1.0 - stripe);
                if show == 0.0 {
                    continue;
                }
                let mut over = *pixel;
                if look.has_groove {
                    blend(&mut over, look.groove, cover(distance - GROOVE));
                }
                let from_spot = (bar.along(place) - look.spot).abs() / LIGHT_REACH;
                let near = look.lit * ((1.0 - from_spot) / 0.7).clamp(0.0, 1.0);
                let color = mix(look.line, look.light, near);
                let alpha = look.idle + (1.0 - look.idle) * near;
                blend(&mut over, color, alpha * cover(distance));
                if show == 1.0 {
                    *pixel = over;
                } else {
                    blend(pixel, rgb(over), show);
                }
            }
        }
    }

    /// Light on the top of the pad that fades towards its edge.
    fn glow(
        &mut self,
        center: Point,
        radius: f32,
        squash: f32,
        color: Rgb,
        strength: f32,
        top: &[u8],
    ) {
        self.each(center, radius, squash, |pixel, index, dx, dy| {
            let near = 1.0 - dx.hypot(dy);
            if near > 0.0 && top[index] > 0 {
                let alpha = near * strength * f32::from(top[index]) / 255.0;
                blend(pixel, color, alpha);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTHS: Widths = [Some(8.0); 4];

    fn touch(x: f64, y: f64) -> Contact {
        Contact { id: 0, x, y }
    }

    fn settle(pad: &mut Pad, widths: &Widths) {
        for _ in 0..1000 {
            if !pad.step(widths, 0.016, true) {
                return;
            }
        }
        panic!("the pad never settles");
    }

    #[test]
    fn dots_rise_under_a_finger_and_sink_after_it() {
        let mut pad = Pad::new((117.0, 72.0), &WIDTHS);
        pad.touch(&[touch(60.0, 30.0)]);
        settle(&mut pad, &WIDTHS);
        let highest = pad.dots.iter().max_by(|a, b| a.height.total_cmp(&b.height));
        let highest = highest.unwrap();
        assert!((highest.x - 60.0).hypot(highest.y - 30.0) < DOT_SPACING);
        assert_eq!(pad.lit, [0.0; 4]);

        pad.touch(&[]);
        settle(&mut pad, &WIDTHS);
        assert!(pad.dots.iter().all(|d| d.height == 0.0));
    }

    #[test]
    fn a_finger_that_rests_changes_nothing() {
        let mut pad = Pad::new((117.0, 72.0), &WIDTHS);
        assert!(!pad.touch(&[]));
        assert!(pad.touch(&[touch(60.0, 30.0)]));
        assert!(!pad.touch(&[touch(60.0, 30.0)]));
        assert!(pad.touch(&[touch(60.5, 30.0)]));
        assert!(pad.touch(&[]));
    }

    #[test]
    fn a_strip_lights_up_where_the_finger_is() {
        for (contact, edge, spot) in [
            (touch(4.0, 36.0), Edge::Left, 0.5),
            (touch(113.0, 1.0), Edge::Right, 0.0),
            (touch(108.5, 68.0), Edge::Bottom, 1.0),
            (touch(58.5, 2.0), Edge::Top, 0.5),
        ] {
            let mut pad = Pad::new((117.0, 72.0), &WIDTHS);
            pad.touch(&[contact]);
            settle(&mut pad, &WIDTHS);
            assert!(EDGES.iter().all(|&e| pad.is_lit(e) == (e == edge)));
            assert!((pad.spot[edge as usize] - spot).abs() < 0.01, "{edge:?}");
            assert!(pad.dots.iter().all(|d| d.height == 0.0));
        }
    }

    #[test]
    fn an_edge_that_is_off_acts_like_the_rest_of_the_pad() {
        let mut pad = Pad::new((117.0, 72.0), &WIDTHS);
        pad.touch(&[touch(4.0, 36.0)]);
        settle(&mut pad, &[None, Some(8.0), Some(8.0), Some(8.0)]);
        assert!(!pad.is_lit(Edge::Left));
        assert!(pad.dots.iter().any(|d| d.height > 10.0));
    }

    #[test]
    fn a_click_on_a_strip_finds_it() {
        let pad = Pad::new((117.0, 72.0), &WIDTHS);
        for (x, y, edge) in [
            (3.0, 30.0, Some(Edge::Left)),
            (114.0, 30.0, Some(Edge::Right)),
            (60.0, 69.0, Some(Edge::Bottom)),
            (60.0, 3.0, Some(Edge::Top)),
            (60.0, 30.0, None),
        ] {
            assert_eq!(pad.hit(pad.project(x, y, 0.0), &WIDTHS), edge);
        }
        assert_eq!(pad.hit((5.0, 5.0), &WIDTHS), None);
    }

    #[test]
    fn a_click_finds_a_corner_only_on_its_spot_or_just_beside_it() {
        let pad = Pad::new((117.0, 72.0), &WIDTHS);
        for corner in CORNERS {
            let (x, y) = pad.spot_middle(corner);
            let at = |dx: f32, dy: f32| pad.corner_at(pad.project(x + dx, y + dy, 0.0));
            for (dx, dy) in [(0.0, 0.0), (4.9, 0.0), (-4.9, 0.0), (0.0, 4.9), (0.0, -4.9)] {
                assert_eq!(at(dx, dy), Some(corner), "{dx} {dy}");
            }
            for (dx, dy) in [(6.7, 0.0), (-6.7, 0.0), (0.0, 5.2), (0.0, -5.2), (5.5, 4.0)] {
                assert_eq!(at(dx, dy), None, "{dx} {dy}");
            }
        }
        // Beside the spot, the bar is still easy to hit.
        let beside = pad.project(3.0, 10.5, 0.0);
        assert_eq!(pad.corner_at(beside), None);
        assert_eq!(pad.hit(beside, &WIDTHS), Some(Edge::Left));
    }

    #[test]
    fn no_bar_touches_a_corner_spot() {
        for size in [(117.0, 72.0), (90.0, 60.0), (170.0, 110.0)] {
            let mut pad = Pad::new(size, &WIDTHS);
            for width in 3..=30 {
                settle(&mut pad, &[Some(width as f32); 4]);
                for corner in CORNERS {
                    for edge in EDGES {
                        let gap = pad.bar(edge).distance(pad.spot_middle(corner));
                        assert!(gap > SPOT_RADIUS + 0.6, "{size:?} {width} {corner:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_light_grows_inwards_from_the_same_line() {
        let mut pad = Pad::new((117.0, 72.0), &WIDTHS);
        let mut last = 0.0;
        for width in 3..=30 {
            let widths = [Some(8.0), Some(width as f32), Some(8.0), Some(8.0)];
            assert!(pad.is_resizing(&widths));
            settle(&mut pad, &widths);
            assert!(!pad.is_resizing(&widths));
            let bar = pad.bar(Edge::Right);
            assert!((bar.middle.0 + bar.half.0 - (117.0 - INSET)).abs() < 0.001);
            assert!(bar.half.0 > last);
            last = bar.half.0;
        }
    }

    #[test]
    fn expanding_a_corner_pushes_back_only_its_end_of_the_strip() {
        let mut pad = Pad::new((117.0, 72.0), &WIDTHS);
        let before = EDGES.map(|edge| pad.bar(edge).ends());
        for corner in CORNERS {
            let mut widths = [12; 4];
            widths[corner as usize] = 30;
            pad.set_corner_widths(widths);
            let edge = match corner {
                Corner::TopLeft | Corner::TopRight => Edge::Top,
                _ => Edge::Bottom,
            };
            let (start, end) = pad.bar(edge).ends();
            let (left, right) = pad.spot_bar(corner).ends();
            let original = before[edge as usize];
            if matches!(corner, Corner::TopLeft | Corner::BottomLeft) {
                assert_eq!(start, right + CORNER_GAP);
                assert_eq!(end, original.1);
            } else {
                assert_eq!(end, left - CORNER_GAP);
                assert_eq!(start, original.0);
            }
            for other in EDGES {
                if other != edge {
                    assert_eq!(pad.bar(other).ends(), before[other as usize]);
                }
            }
            pad.set_corner_widths([12; 4]);
            assert_eq!(pad.bar(edge).ends(), original);
        }
    }

    #[test]
    fn resizing_any_strip_preserves_all_strip_ends() {
        let mut pad = Pad::new((117.0, 72.0), &WIDTHS);
        let ends = |pad: &Pad| EDGES.map(|edge| pad.bar(edge).ends());
        let before = ends(&pad);
        for i in 0..4 {
            let mut widths = WIDTHS;
            widths[i] = Some(30.0);
            settle(&mut pad, &widths);
            assert_eq!(ends(&pad), before);
            settle(&mut pad, &WIDTHS);
            assert_eq!(ends(&pad), before);
        }
    }

    #[test]
    fn pixels_lead_back_to_the_pad() {
        let pad = Pad::new((117.0, 72.0), &WIDTHS);
        let to_pad = pad.to_pad(1.5, 24.0);
        for (x, y) in [(0.0, 0.0), (117.0, 0.0), (30.0, 70.0), (100.0, 40.0)] {
            let seen = pad.project(x, y, 0.0);
            let back = to_pad.apply(((seen.0 + 24.0) * 1.5, (seen.1 + 24.0) * 1.5));
            assert!((back.0 - x).hypot(back.1 - y) < 0.05, "{back:?}");
        }
    }
}
