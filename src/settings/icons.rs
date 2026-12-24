//! The icons in the settings window, made of lines with round ends.

use crate::canvas::Point;

#[derive(Clone, Copy)]
pub struct Icon {
    pub strokes: &'static [Stroke],
    /// The width and height of the area that the points are in.
    pub size: f32,
    pub thickness: f32,
}

#[derive(Clone, Copy)]
pub enum Stroke {
    Line(&'static [Point]),
    /// Part of a circle, clockwise from one angle to another in degrees.
    Arc {
        center: Point,
        radius: f32,
        from: f32,
        to: f32,
    },
    /// A box with round corners, from its top left to its bottom right.
    Rounded(Point, Point, f32),
}
use Stroke::{Arc, Line, Rounded};

impl Stroke {
    pub fn points(&self) -> Vec<Point> {
        match *self {
            Line(points) => points.to_vec(),
            Arc {
                center,
                radius,
                from,
                to,
            } => arc(center, radius, from, to),
            Rounded((left, top), (right, bottom), r) => {
                let mut points = arc((right - r, top + r), r, -90.0, 0.0);
                points.extend(arc((right - r, bottom - r), r, 0.0, 90.0));
                points.extend(arc((left + r, bottom - r), r, 90.0, 180.0));
                points.extend(arc((left + r, top + r), r, 180.0, 270.0));
                points.push((right - r, top));
                points
            }
        }
    }
}

fn arc(center: Point, radius: f32, from: f32, to: f32) -> Vec<Point> {
    let steps = ((to - from) / 10.0).ceil();
    (0..=steps as i32)
        .map(|i| {
            let angle = from + (to - from) * i as f32 / steps;
            let (sin, cos) = angle.to_radians().sin_cos();
            (center.0 + radius * cos, center.1 + radius * sin)
        })
        .collect()
}

const fn icon(strokes: &'static [Stroke]) -> Icon {
    Icon {
        strokes,
        size: 24.0,
        thickness: 2.4,
    }
}

/// These are shown smaller, so their lines are thicker.
const fn arrow(strokes: &'static [Stroke]) -> Icon {
    Icon {
        thickness: 3.0,
        ..icon(strokes)
    }
}

const fn circle(center: Point, radius: f32) -> Stroke {
    part(center, radius, 0.0, 360.0)
}

const fn part(center: Point, radius: f32, from: f32, to: f32) -> Stroke {
    Arc {
        center,
        radius,
        from,
        to,
    }
}

pub const VOLUME: Icon = icon(&[
    Line(&[
        (4.0, 9.0),
        (4.0, 15.0),
        (8.0, 15.0),
        (13.0, 19.0),
        (13.0, 5.0),
        (8.0, 9.0),
        (4.0, 9.0),
    ]),
    part((13.85, 12.0), 4.0, -48.6, 48.6),
    part((13.2, 12.0), 8.0, -43.4, 43.4),
]);
pub const BRIGHTNESS: Icon = icon(&[
    circle((12.0, 12.0), 4.0),
    Line(&[(12.0, 2.0), (12.0, 4.0)]),
    Line(&[(12.0, 20.0), (12.0, 22.0)]),
    Line(&[(2.0, 12.0), (4.0, 12.0)]),
    Line(&[(20.0, 12.0), (22.0, 12.0)]),
    Line(&[(4.9, 4.9), (6.3, 6.3)]),
    Line(&[(17.7, 17.7), (19.1, 19.1)]),
    Line(&[(4.9, 19.1), (6.3, 17.7)]),
    Line(&[(17.7, 6.3), (19.1, 4.9)]),
]);
pub const VIDEO: Icon = icon(&[Line(&[(7.0, 5.0), (19.0, 12.0), (7.0, 19.0), (7.0, 5.0)])]);
pub const TRACK: Icon = icon(&[
    Line(&[(5.0, 5.0), (14.0, 12.0), (5.0, 19.0), (5.0, 5.0)]),
    Line(&[(19.0, 5.0), (19.0, 19.0)]),
]);
pub const SCROLL: Icon = icon(&[
    Rounded((7.0, 2.0), (17.0, 22.0), 5.0),
    Line(&[(12.0, 6.0), (12.0, 10.0)]),
]);
pub const ZOOM: Icon = icon(&[
    circle((10.5, 10.5), 6.5),
    Line(&[(15.5, 15.5), (21.0, 21.0)]),
    Line(&[(10.5, 8.0), (10.5, 13.0)]),
    Line(&[(8.0, 10.5), (13.0, 10.5)]),
]);
pub const KEYS: Icon = icon(&[
    Rounded((2.0, 6.0), (22.0, 18.0), 2.5),
    Line(&[(6.0, 10.0), (6.1, 10.0)]),
    Line(&[(10.0, 10.0), (10.1, 10.0)]),
    Line(&[(14.0, 10.0), (14.1, 10.0)]),
    Line(&[(18.0, 10.0), (18.1, 10.0)]),
    Line(&[(8.0, 14.0), (16.0, 14.0)]),
]);
pub const WINDOWS: Icon = icon(&[
    Rounded((2.0, 7.5), (17.0, 20.5), 2.0),
    Line(&[(2.0, 11.5), (17.0, 11.5)]),
    Line(&[(7.0, 7.5), (7.0, 5.5)]),
    part((9.0, 5.5), 2.0, 180.0, 270.0),
    Line(&[(9.0, 3.5), (20.0, 3.5)]),
    part((20.0, 5.5), 2.0, -90.0, 0.0),
    Line(&[(22.0, 5.5), (22.0, 14.5)]),
    part((20.0, 14.5), 2.0, 0.0, 90.0),
    Line(&[(20.0, 16.5), (17.0, 16.5)]),
]);
pub const OFF: Icon = icon(&[
    Line(&[(12.0, 3.0), (12.0, 12.0)]),
    part((12.0, 12.6), 8.0, -44.5, 224.5),
]);

pub const MUTE: Icon = icon(&[
    Line(&[
        (4.0, 9.0),
        (4.0, 15.0),
        (8.0, 15.0),
        (13.0, 19.0),
        (13.0, 5.0),
        (8.0, 9.0),
        (4.0, 9.0),
    ]),
    Line(&[(16.5, 9.0), (22.5, 15.0)]),
    Line(&[(22.5, 9.0), (16.5, 15.0)]),
]);
pub const PLAY_PAUSE: Icon = icon(&[
    Line(&[(3.0, 5.0), (12.0, 12.0), (3.0, 19.0), (3.0, 5.0)]),
    Line(&[(16.0, 5.0), (16.0, 19.0)]),
    Line(&[(21.0, 5.0), (21.0, 19.0)]),
]);
pub const PREVIOUS: Icon = icon(&[
    Line(&[(19.0, 5.0), (10.0, 12.0), (19.0, 19.0), (19.0, 5.0)]),
    Line(&[(5.0, 5.0), (5.0, 19.0)]),
]);

pub const UP: Icon = arrow(&[
    Line(&[(12.0, 20.0), (12.0, 4.0)]),
    Line(&[(5.0, 11.0), (12.0, 4.0), (19.0, 11.0)]),
]);
pub const DOWN: Icon = arrow(&[
    Line(&[(12.0, 4.0), (12.0, 20.0)]),
    Line(&[(5.0, 13.0), (12.0, 20.0), (19.0, 13.0)]),
]);
pub const LEFT: Icon = arrow(&[
    Line(&[(20.0, 12.0), (4.0, 12.0)]),
    Line(&[(11.0, 5.0), (4.0, 12.0), (11.0, 19.0)]),
]);
pub const RIGHT: Icon = arrow(&[
    Line(&[(4.0, 12.0), (20.0, 12.0)]),
    Line(&[(13.0, 5.0), (20.0, 12.0), (13.0, 19.0)]),
]);

pub const GENERAL: Icon = Icon {
    strokes: &[
        Line(&[(2.0, 5.0), (9.0, 5.0)]),
        Line(&[(13.0, 5.0), (14.0, 5.0)]),
        Line(&[(2.0, 11.0), (3.0, 11.0)]),
        Line(&[(7.0, 11.0), (14.0, 11.0)]),
        circle((11.0, 5.0), 2.0),
        circle((5.0, 11.0), 2.0),
    ],
    size: 16.0,
    thickness: 1.6,
};
pub const CLOSE: Icon = Icon {
    strokes: &[
        Line(&[(1.0, 1.0), (11.0, 11.0)]),
        Line(&[(11.0, 1.0), (1.0, 11.0)]),
    ],
    size: 12.0,
    thickness: 1.6,
};
