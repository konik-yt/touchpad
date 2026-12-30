/// Swings per second, in radians, and how much of the swing is damped. 1 would never overshoot.
const SPRING_SPEED: f32 = 17.0;
const SPRING_DAMPING: f32 = 0.92;

/// Which window is chosen, and where the row of windows is on its way there.
pub struct Row {
    count: i32,
    /// The target slot keeps counting through each lap, so wrapping never reverses motion.
    pub target: i32,
    /// The window in the middle. In between two windows while the row moves.
    pub at: f32,
    speed: f32,
}

impl Row {
    pub fn new(count: usize) -> Self {
        Self {
            count: count as i32,
            target: 0,
            at: 0.0,
            speed: 0.0,
        }
    }

    pub fn chosen(&self) -> usize {
        self.target.rem_euclid(self.count) as usize
    }

    pub fn return_to_front(&mut self) {
        self.target = (self.at / self.count as f32).round() as i32 * self.count;
    }

    pub fn step(&mut self, direction: i32) {
        if self.count > 1 {
            self.target += direction;
        }
    }

    /// Goes to the chosen window at once.
    pub fn jump(&mut self) {
        self.at = self.target as f32;
        self.speed = 0.0;
    }

    pub fn advance(&mut self, seconds: f32) {
        // Small steps give the same movement at every screen refresh rate.
        let parts = (seconds / 0.002).ceil().max(1.0);
        let dt = seconds / parts;
        for _ in 0..parts as usize {
            let pull = (self.target as f32 - self.at) * SPRING_SPEED * SPRING_SPEED;
            self.speed += (pull - 2.0 * SPRING_DAMPING * SPRING_SPEED * self.speed) * dt;
            self.at += self.speed * dt;
        }
    }
}

/// Goes from 0 to 1, fast at first and then softly, without overshooting.
pub fn settle(seconds: f32, speed: f32) -> f32 {
    let t = (seconds * speed).max(0.0);
    1.0 - (1.0 + t) * (-t).exp()
}

pub type Point = [f32; 2];
/// Top left, top right, bottom right, bottom left.
pub type Corners = [Point; 4];
pub type Matrix = [[f32; 3]; 3];

pub fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn mix_corners(a: Corners, b: Corners, t: f32) -> Corners {
    std::array::from_fn(|i| [mix(a[i][0], b[i][0], t), mix(a[i][1], b[i][1], t)])
}

pub fn rectangle(left: f32, top: f32, width: f32, height: f32) -> Corners {
    [
        [left, top],
        [left + width, top],
        [left + width, top + height],
        [left, top + height],
    ]
}

/// The largest share of the screen that the chosen window takes, across and down.
const CARD: [f32; 2] = [0.56, 0.58];
/// The space between two windows, as a share of the screen's width.
const GAP: f32 = 0.012;
/// How far the windows at the sides are turned, in radians, and how much smaller they are.
const TURN: f32 = 0.3;
const SIDE: f32 = 0.8;
/// The middle of the row, as a share of the screen's height. The title goes below it.
const MIDDLE: f32 = 0.47;
/// The distance to the eye, in screen widths. Shorter makes turned windows look more slanted.
const EYE: f32 = 1.5;

/// Where a window is drawn.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub slot: i32,
    pub index: usize,
    pub offset: f32,
    pub corners: Corners,
    /// 1 in the middle, 0 from the next window on.
    pub near: f32,
    /// Fades out far to the side.
    pub alpha: f32,
}

/// The size a window gets in the middle of the row. Small windows stay as they are.
pub fn card_size(window: [f32; 2], screen: [f32; 2]) -> [f32; 2] {
    let [w, h] = window.map(|side| side.max(1.0));
    let scale = (screen[0] * CARD[0] / w)
        .min(screen[1] * CARD[1] / h)
        .min(1.0);
    [w * scale, h * scale]
}

/// Four slots either side of the center cover the entire visible part of the row.
pub const VISIBLE_SLOTS: usize = 8;

/// Place only the visible stretch of the repeating row. Small lists reuse the
/// same window texture on both sides, with independent motion for each copy.
pub fn arrange(sizes: &[[f32; 2]], at: f32, screen: [f32; 2]) -> Vec<Place> {
    let index = |slot: i32| slot.rem_euclid(sizes.len() as i32) as usize;
    let gap = |slot: i32| {
        let width = sizes[index(slot)][0] + sizes[index(slot + 1)][0];
        width * (1.0 + SIDE) / 4.0 + GAP * screen[0]
    };
    let left = at.floor() as i32;
    let first = if sizes.len() == 1 { 0 } else { left - 3 };
    let count = if sizes.len() == 1 { 1 } else { VISIBLE_SLOTS };
    let mut middle = -(at - left as f32) * gap(left);
    for slot in first..left {
        middle -= gap(slot);
    }
    (first..first + count as i32)
        .map(|slot| {
            let i = index(slot);
            let [w, h] = sizes[i];
            let away = slot as f32 - at;
            let center = screen[0] / 2.0 + middle;
            middle += gap(slot);
            let side = away.clamp(-1.0, 1.0);
            // Eases in and out of the middle, so that turning has no hard start.
            let turned = side.abs() * side.abs() * (3.0 - 2.0 * side.abs());
            let scale = mix(1.0, SIDE, turned) * (1.0 - 0.05 * (away.abs() - 1.0).clamp(0.0, 4.0));
            let (sin, cos) = (TURN * turned * side.signum()).sin_cos();
            let eye = EYE * screen[0];
            let corner = |x: f32, y: f32| {
                let (x, y) = (x * w * scale / 2.0, y * h * scale / 2.0);
                // The edge away from the middle comes forward, as on a curved screen.
                let depth = eye / (eye - x * sin);
                [center + x * cos * depth, screen[1] * MIDDLE + y * depth]
            };
            Place {
                slot,
                index: i,
                offset: away,
                corners: [
                    corner(-1.0, -1.0),
                    corner(1.0, -1.0),
                    corner(1.0, 1.0),
                    corner(-1.0, 1.0),
                ],
                near: 1.0 - turned,
                alpha: (4.0 - away.abs()).clamp(0.0, 1.0),
            }
        })
        .collect()
}

/// The matrix that turns a point on the screen into a place on the window, from 0 to 1 each way.
/// None if the corners do not form a window.
pub fn screen_to_card(c: &Corners) -> Option<Matrix> {
    let [[x0, y0], [x1, y1], [x2, y2], [x3, y3]] = *c;
    let (dx1, dx2, sx) = (x1 - x2, x3 - x2, x0 - x1 + x2 - x3);
    let (dy1, dy2, sy) = (y1 - y2, y3 - y2, y0 - y1 + y2 - y3);
    let bottom = dx1 * dy2 - dx2 * dy1;
    if bottom.abs() < 1e-3 {
        return None;
    }
    let g = (sx * dy2 - dx2 * sy) / bottom;
    let h = (dx1 * sy - sx * dy1) / bottom;
    let m = [
        [x1 - x0 + g * x1, x3 - x0 + h * x3, x0],
        [y1 - y0 + g * y1, y3 - y0 + h * y3, y0],
        [g, h, 1.0],
    ];
    // The inverse, up to a factor.
    let minor = |r: usize, c: usize| {
        let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let mut inverse: Matrix = std::array::from_fn(|r| std::array::from_fn(|c| minor(c, r)));
    // The same factor in the middle of the window every time, so that matrices can be mixed.
    let middle = [(x0 + x1 + x2 + x3) / 4.0, (y0 + y1 + y2 + y3) / 4.0];
    let factor = inverse[2][0] * middle[0] + inverse[2][1] * middle[1] + inverse[2][2];
    if factor.abs() < 1e-9 {
        return None;
    }
    inverse.iter_mut().flatten().for_each(|v| *v /= factor);
    Some(inverse)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCREEN: [f32; 2] = [1920.0, 1080.0];
    #[test]
    fn the_row_arrives_quickly_and_barely_overshoots() {
        let mut row = Row::new(3);
        row.step(1);
        let mut most: f32 = 0.0;
        for _ in 0..24 {
            row.advance(1.0 / 60.0);
            most = most.max(row.at);
        }
        assert!(
            (row.at - 1.0).abs() < 0.02 && most < 1.02,
            "{} {most}",
            row.at
        );
    }

    #[test]
    fn the_row_moves_the_same_at_every_refresh_rate() {
        let at = |rate: usize| {
            let mut row = Row::new(2);
            row.step(1);
            (0..rate / 10).for_each(|_| row.advance(1.0 / rate as f32));
            row.at
        };
        assert!((at(60) - at(240)).abs() < 0.02);
    }

    #[test]
    fn the_row_wraps_in_both_directions_without_reversing() {
        let mut row = Row::new(2);
        row.step(-1);
        assert_eq!(row.chosen(), 1);
        row.advance(0.1);
        assert!(row.at < 0.0);
        row.step(1);
        assert_eq!(row.chosen(), 0);
        row.step(1);
        row.step(1);
        assert_eq!(row.chosen(), 0);
        assert_eq!(row.target, 2);
        row.advance(0.4);
        assert!((row.at - 2.0).abs() < 0.02);
        row.return_to_front();
        assert_eq!(row.target, 2);
    }

    #[test]
    fn both_sides_show_the_other_window_when_there_are_two() {
        let sizes = [[900.0, 600.0], [800.0, 500.0]];
        let places = arrange(&sizes, 0.0, SCREEN);
        for slot in [-1, 1] {
            let copy = places.iter().find(|p| p.slot == slot).unwrap();
            assert_eq!(copy.index, 1);
            assert_eq!(copy.alpha, 1.0);
        }
        assert_eq!(arrange(&sizes[..1], 0.0, SCREEN).len(), 1);
    }

    #[test]
    fn the_chosen_window_is_flat_and_in_the_middle() {
        let sizes = [[900.0, 600.0], [400.0, 600.0], [1000.0, 560.0]];
        for i in 0..3 {
            let place = arrange(&sizes, i as f32, SCREEN)
                .into_iter()
                .find(|p| p.offset == 0.0)
                .unwrap();
            let [[l, t], [r, _], [_, b], _] = place.corners;
            assert!(((l + r) / 2.0 - 960.0).abs() < 0.1);
            assert!((r - l - sizes[i][0]).abs() < 0.1 && (b - t - sizes[i][1]).abs() < 0.1);
            assert_eq!(place.near, 1.0);
        }
    }

    #[test]
    fn the_row_moves_without_jumps() {
        let sizes = [[900.0, 600.0], [400.0, 600.0], [1000.0, 560.0]];
        let left = |at: f32, slot: i32| {
            arrange(&sizes, at, SCREEN)
                .into_iter()
                .find(|p| p.slot == slot)
                .unwrap()
                .corners[0][0]
        };
        for step in -320..420 {
            let at = step as f32 / 100.0;
            for i in at.floor() as i32 - 1..=at.floor() as i32 + 1 {
                let moved = left(at, i) - left(at + 0.01, i);
                assert!((0.0..30.0).contains(&moved), "window {i} at {at}: {moved}");
            }
        }
    }

    #[test]
    fn small_windows_are_not_blown_up() {
        assert_eq!(card_size([300.0, 200.0], SCREEN), [300.0, 200.0]);
        let [w, h] = card_size([1920.0, 1040.0], SCREEN);
        assert!(w <= 1920.0 * CARD[0] + 0.1 && h <= 1080.0 * CARD[1] + 0.1);
    }

    #[test]
    fn the_matrix_finds_every_corner() {
        let corners = arrange(&[[900.0, 600.0], [800.0, 500.0]], 0.0, SCREEN)
            .into_iter()
            .find(|p| p.slot == 1)
            .unwrap()
            .corners;
        let m = screen_to_card(&corners).unwrap();
        for ([x, y], wanted) in
            corners
                .into_iter()
                .zip([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]])
        {
            let [u, v, w] = m.map(|row| row[0] * x + row[1] * y + row[2]);
            assert!((u / w - wanted[0]).abs() < 0.001 && (v / w - wanted[1]).abs() < 0.001);
        }
        assert!(screen_to_card(&[[5.0, 5.0]; 4]).is_none());
    }
}
