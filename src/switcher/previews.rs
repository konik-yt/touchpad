//! Small pictures of windows, kept in memory so that a minimized window can still
//! show what was in it. A picture of a window that keeps its content from screen
//! capture is never kept or shown.

use super::windows as open;

/// The largest picture that is kept.
pub const MOST: (u32, u32) = (360, 225);
/// The bytes of all kept pictures together, which is about 16 of them. The
/// oldest ones make room for new ones.
const BUDGET: usize = 3 * 1024 * 1024;

/// A small picture with three bytes for each pixel: blue, green and red.
#[derive(Debug, Clone, PartialEq)]
pub struct Small {
    pub width: u32,
    pub height: u32,
    pub bgr: Vec<u8>,
}

impl Small {
    /// A copy of a picture that fits into `MOST`. Each pixel of `bytes` takes
    /// `step` bytes and starts with blue, green and red. `None` if the size does
    /// not fit the bytes.
    pub fn shrink(width: u32, height: u32, step: usize, bytes: &[u8]) -> Option<Self> {
        let (w, h) = (width as usize, height as usize);
        if w == 0 || h == 0 || step < 3 || bytes.len() < w * h * step {
            return None;
        }
        let (small_w, small_h) = open::fit((width, height), MOST);
        let (out_w, out_h) = (small_w as usize, small_h as usize);
        let mut bgr = Vec::with_capacity(out_w * out_h * 3);
        // Each new pixel is the average of the ones it covers, so text does not
        // turn into noise.
        for y in 0..out_h {
            let rows = y * h / out_h..(y + 1) * h / out_h;
            for x in 0..out_w {
                let columns = x * w / out_w..(x + 1) * w / out_w;
                let mut sum = [0u32; 3];
                for row in rows.clone() {
                    for column in columns.clone() {
                        let at = (row * w + column) * step;
                        for (sum, &byte) in sum.iter_mut().zip(&bytes[at..at + 3]) {
                            *sum += u32::from(byte);
                        }
                    }
                }
                let count = (rows.len() * columns.len()) as u32;
                bgr.extend(sum.map(|sum| (sum / count) as u8));
            }
        }
        Some(Self {
            width: small_w,
            height: small_h,
            bgr,
        })
    }

    /// The pixels as 0xFFRRGGBB.
    pub fn pixels(&self) -> Vec<u32> {
        let (pixels, _) = self.bgr.as_chunks::<3>();
        pixels
            .iter()
            .map(|&[b, g, r]| u32::from_le_bytes([b, g, r, 255]))
            .collect()
    }
}

struct Entry {
    window: isize,
    /// The process and the thread, because Windows can reuse a handle.
    owner: (u32, u32),
    picture: Small,
}

/// The kept pictures, the oldest first. Callers say who owns a window now and
/// whether it can be captured, so tests need no windows.
#[derive(Default)]
pub struct Previews(Vec<Entry>);

impl Previews {
    fn keep(&mut self, window: isize, owner: Option<(u32, u32)>, capturable: bool, picture: Small) {
        self.forget(window);
        let Some(owner) = owner.filter(|_| capturable) else {
            return;
        };
        self.0.push(Entry {
            window,
            owner,
            picture,
        });
        let mut bytes: usize = self.0.iter().map(|entry| entry.picture.bgr.len()).sum();
        while bytes > BUDGET {
            bytes -= self.0.remove(0).picture.bgr.len();
        }
    }

    /// The picture of a window. It is dropped if the window now blocks capture,
    /// or if the handle belongs to another window by now.
    fn get(
        &mut self,
        window: isize,
        owner: Option<(u32, u32)>,
        capturable: bool,
    ) -> Option<&Small> {
        let index = self.0.iter().position(|entry| entry.window == window)?;
        if !capturable || owner != Some(self.0[index].owner) {
            self.0.remove(index);
            return None;
        }
        Some(&self.0[index].picture)
    }

    pub fn forget(&mut self, window: isize) {
        self.0.retain(|entry| entry.window != window);
    }

    /// Drops the pictures of windows that are closed or block capture, so that
    /// none comes back if the protection is switched off again.
    pub fn prune(
        &mut self,
        owner: impl Fn(isize) -> Option<(u32, u32)>,
        capturable: impl Fn(isize) -> bool,
    ) {
        self.0
            .retain(|entry| owner(entry.window) == Some(entry.owner) && capturable(entry.window));
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Keeps a picture of a window that is open now.
    pub fn keep_open(&mut self, window: isize, picture: Option<Small>) {
        if let Some(picture) = picture {
            let (owner, capturable) = (open::owner(window), open::can_capture(window));
            self.keep(window, owner, capturable, picture);
        }
    }

    /// The kept picture of a window, if it may still be shown.
    pub fn of_open(&mut self, window: isize) -> Option<&Small> {
        self.get(window, open::owner(window), open::can_capture(window))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: Option<(u32, u32)> = Some((12, 14));

    fn small(value: u8) -> Small {
        Small::shrink(360, 225, 3, &vec![value; 360 * 225 * 3]).unwrap()
    }

    #[test]
    fn a_picture_shrinks_to_fit_and_averages() {
        let dark_and_light: Vec<u8> = [[0, 0, 0, 0], [200, 100, 50, 0]].concat().repeat(360 * 450);
        let picture = Small::shrink(720, 450, 4, &dark_and_light).unwrap();
        assert_eq!((picture.width, picture.height), MOST);
        assert_eq!(picture.bgr[..3], [100, 50, 25]);
        assert_eq!(picture.bgr.len(), 360 * 225 * 3);
        assert_eq!(picture.pixels()[0], 0xFF19_3264);
        // A small picture stays as it is.
        let tiny = Small::shrink(2, 1, 3, &[1, 2, 3, 4, 5, 6]).unwrap();
        assert_eq!(
            (tiny.width, tiny.height, tiny.bgr),
            (2, 1, vec![1, 2, 3, 4, 5, 6])
        );
        assert_eq!(Small::shrink(2, 2, 3, &[0; 11]), None);
        assert_eq!(Small::shrink(0, 2, 3, &[]), None);
    }

    #[test]
    fn the_pictures_stay_within_the_budget() {
        let mut previews = Previews::default();
        for window in 0..100 {
            previews.keep(window, OWNER, true, small(1));
        }
        let kept = previews
            .0
            .iter()
            .map(|entry| entry.picture.bgr.len())
            .sum::<usize>();
        assert!(kept <= BUDGET && kept + 360 * 225 * 3 > BUDGET);
        // The oldest ones went first.
        assert!(previews.get(0, OWNER, true).is_none());
        assert!(previews.get(99, OWNER, true).is_some());
        // A newer picture of a window takes the place of the old one.
        previews.keep(99, OWNER, true, small(2));
        assert_eq!(previews.get(99, OWNER, true).unwrap().bgr[0], 2);
        assert_eq!(
            previews.0.iter().filter(|entry| entry.window == 99).count(),
            1
        );
    }

    #[test]
    fn a_window_that_blocks_capture_never_shows_an_older_picture() {
        let mut previews = Previews::default();
        previews.keep(1, OWNER, false, small(1));
        assert!(previews.get(1, OWNER, true).is_none(), "kept while blocked");

        previews.keep(1, OWNER, true, small(1));
        assert!(
            previews.get(1, OWNER, false).is_none(),
            "shown while blocked"
        );
        assert!(
            previews.get(1, OWNER, true).is_none(),
            "shown after it was blocked"
        );

        previews.keep(1, OWNER, true, small(1));
        previews.keep(1, OWNER, false, small(2));
        assert!(previews.is_empty(), "the older picture stayed");
    }

    #[test]
    fn a_closed_window_leaves() {
        let mut previews = Previews::default();
        previews.keep(1, OWNER, true, small(1));
        previews.keep(2, OWNER, true, small(2));
        previews.prune(|window| OWNER.filter(|_| window == 2), |_| true);
        assert!(previews.get(1, OWNER, true).is_none());
        assert!(previews.get(2, OWNER, true).is_some());
        // Windows gave the handle to another window.
        assert!(previews.get(2, Some((99, 1)), true).is_none());
        assert!(previews.is_empty());
    }
}
