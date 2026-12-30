//! A blurred picture of the screen, for behind the deck. It has one point for
//! every 8 pixels, which is enough because nothing in it is sharp.

/// The distance between two points, in pixels of the screen. A point lies on the
/// corner of a block of this size, so the pixels of a block only mix its corners.
pub const BLOCK: usize = 8;

/// How often each step of the blur runs. Three times comes close to a bell curve.
const PASSES: usize = 3;

type Color = [f32; 3];

pub struct Blurred {
    /// How many points a row has, one more than there are blocks.
    pub stride: usize,
    /// Red, green and blue from 0 to 1.
    points: Vec<Color>,
}

impl Blurred {
    /// The size of the small copy of a screen that `new` needs, which is two
    /// pixels for each block.
    pub fn copy_size((width, height): (u32, u32)) -> (u32, u32) {
        let side = |length: u32| length.div_ceil(BLOCK as u32).max(1) * 2;
        (side(width), side(height))
    }

    /// `None` if the size does not fit the pixels.
    pub fn new((width, height): (u32, u32), pixels: &[u32]) -> Option<Self> {
        let (width, height) = (width as usize, height as usize);
        let (across, down) = (width / 2, height / 2);
        if across == 0 || down == 0 || pixels.len() != width * height {
            return None;
        }
        let mut blocks = Vec::with_capacity(across * down);
        for y in 0..down {
            for x in 0..across {
                let at = y * 2 * width + x * 2;
                blocks.push(average([at, at + 1, at + width, at + width + 1].map(
                    |at| {
                        let [b, g, r, _] = pixels[at].to_le_bytes();
                        [r, g, b].map(|value| f32::from(value) / 255.0)
                    },
                )));
            }
        }
        // The same part of a small and a large screen, about 20 pixels at 1600.
        let radius = ((down as f32 / 100.0).round() as usize).max(1);
        let mut other = blocks.clone();
        for _ in 0..PASSES {
            for row in 0..down {
                smooth(&blocks, &mut other, row * across, 1, across, radius);
            }
            for column in 0..across {
                smooth(&other, &mut blocks, column, across, down, radius);
            }
        }
        drop(other);

        let stride = across + 1;
        let mut points = Vec::with_capacity(stride * (down + 1));
        for y in 0..=down {
            let rows = [y.saturating_sub(1), y.min(down - 1)].map(|y| y * across);
            for x in 0..=across {
                let (left, right) = (x.saturating_sub(1), x.min(across - 1));
                let [above, below] = rows;
                points.push(average(
                    [above + left, above + right, below + left, below + right].map(|at| blocks[at]),
                ));
            }
        }
        Some(Self { stride, points })
    }

    /// Whether it has exactly the points that a screen of this size needs.
    pub fn fits(&self, size: (u32, u32)) -> bool {
        let (width, height) = Self::copy_size(size);
        let (stride, rows) = (width as usize / 2 + 1, height as usize / 2 + 1);
        self.stride == stride && self.points.len() == stride * rows
    }

    /// The points above and below a row of pixels, and how far it is between them.
    #[inline(always)]
    pub fn around(&self, y: usize) -> (&[Color], &[Color], f32) {
        let last = self.points.len() / self.stride - 2;
        let start = (y / BLOCK).min(last) * self.stride;
        let (above, below) = self.points[start..start + 2 * self.stride].split_at(self.stride);
        (above, below, ((y % BLOCK) as f32 + 0.5) / BLOCK as f32)
    }
}

fn average(colors: [Color; 4]) -> Color {
    [0, 1, 2].map(|c| colors.iter().map(|color| color[c]).sum::<f32>() / 4.0)
}

/// Makes each color of a line the average of those up to `radius` away. The line
/// has `count` colors that are `step` apart. Beyond its ends the last one goes on.
fn smooth(
    from: &[Color],
    to: &mut [Color],
    start: usize,
    step: usize,
    count: usize,
    radius: usize,
) {
    let at = |i: isize| from[start + i.clamp(0, count as isize - 1) as usize * step];
    let radius = radius as isize;
    let share = 1.0 / (2 * radius + 1) as f32;
    let mut sum = [0.0; 3];
    for i in -radius..=radius {
        let color = at(i);
        for c in 0..3 {
            sum[c] += color[c];
        }
    }
    for i in 0..count as isize {
        to[start + i as usize * step] = sum.map(|sum| sum * share);
        let (next, last) = (at(i + radius + 1), at(i - radius));
        for c in 0..3 {
            sum[c] += next[c] - last[c];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_screen_stays_plain_up_to_its_edges() {
        let size = Blurred::copy_size((200, 121));
        assert_eq!(size, (50, 32));
        let blurred = Blurred::new(size, &[0xFF_33_66_CC; 50 * 32]).unwrap();
        assert_eq!((blurred.stride, blurred.points.len()), (26, 26 * 17));
        for point in &blurred.points {
            for (value, expected) in point.iter().zip([0.2, 0.4, 0.8]) {
                assert!((value - expected).abs() < 0.001);
            }
        }
        // The last row of pixels has points on both sides too.
        assert_eq!(blurred.around(120).0.len(), 26);
        assert_eq!(blurred.around(0).2, 0.5 / 8.0);
        assert!(Blurred::new((4, 4), &[0; 15]).is_none());
        assert!(Blurred::new((0, 4), &[]).is_none());
    }

    #[test]
    fn a_sharp_edge_becomes_a_soft_one() {
        let (width, height) = (100u32, 60u32);
        let pixels: Vec<u32> = (0..width * height)
            .map(|i| if i % width < 50 { 0 } else { 0xFF_FF_FF })
            .collect();
        let blurred = Blurred::new((width, height), &pixels).unwrap();
        let (row, _, _) = blurred.around(100);
        assert!(row.is_sorted_by(|a, b| a[0] <= b[0] + 0.0001));
        assert!(row[0][0] < 0.001 && row[50][0] > 0.999);
        assert!((row[25][0] - 0.5).abs() < 0.01, "the edge moved");
        assert!(row[24][0] > 0.2 && row[26][0] < 0.8, "the edge is sharp");
    }
}
